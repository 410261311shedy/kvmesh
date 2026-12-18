//! Reed-Solomon 前向錯誤更正（GF(256)、Cauchy 矩陣，系統碼：資料封包原樣送，另外加 m 個同位封包）。
//! 一組 k 個資料封包配 m 個同位封包：任意掉 m 個以內（資料或同位都算）都能補回來。
//! 每個封包先在前面加 2 位元組長度、後面補 0 到同樣長，同位封包算在這個補齊後的內容上。

/// 一組最多幾個資料封包（一張畫格可以分成好幾組）
pub const GROUP: usize = 16;

/// 一組 k 個資料封包要配幾個同位封包：約 25%，至少 1 個；只有 1、2 包的小畫格配 1 個
pub fn parity_count(k: usize) -> usize { if k == 0 { 0 } else { k.div_ceil(4).max(1) } }

struct Tables { exp: [u8; 512], log: [u8; 256] }

static T: std::sync::OnceLock<Tables> = std::sync::OnceLock::new();

fn t() -> &'static Tables {
    T.get_or_init(|| {
        let mut exp = [0u8; 512];
        let mut log = [0u8; 256];
        let mut x: u16 = 1;
        for i in 0..255 {
            exp[i] = x as u8;
            log[x as usize] = i as u8;
            x <<= 1;
            if x & 0x100 != 0 { x ^= 0x11d; }
        }
        for i in 255..512 { exp[i] = exp[i - 255]; }
        Tables { exp, log }
    })
}

fn mul(a: u8, b: u8) -> u8 {
    if a == 0 || b == 0 { return 0; }
    let t = t();
    t.exp[t.log[a as usize] as usize + t.log[b as usize] as usize]
}

fn inv(a: u8) -> u8 { let t = t(); t.exp[255 - t.log[a as usize] as usize] }

/// Cauchy 係數：第 j 個同位封包裡第 i 個資料封包的權重 1/(x_j + y_i)，x_j = 255-j、y_i = i（不重疊）
fn coef(j: usize, i: usize) -> u8 { inv((255 - j) as u8 ^ i as u8) }

/// dst += c * src
fn mul_add(dst: &mut [u8], src: &[u8], c: u8) {
    if c == 0 { return; }
    let t = t();
    let lc = t.log[c as usize] as usize;
    for (d, &s) in dst.iter_mut().zip(src) {
        if s != 0 { *d ^= t.exp[lc + t.log[s as usize] as usize]; }
    }
}

/// 封包內容 → 加長度、補齊到 len
fn framed(p: &[u8], len: usize) -> Vec<u8> {
    let mut v = Vec::with_capacity(len);
    v.extend_from_slice(&(p.len() as u16).to_le_bytes());
    v.extend_from_slice(p);
    v.resize(len, 0);
    v
}

/// 算 m 個同位封包（每個長 2 + 最長資料封包）
#[cfg_attr(not(windows), allow(dead_code))]
pub fn encode(data: &[&[u8]], m: usize) -> Vec<Vec<u8>> {
    let len = 2 + data.iter().map(|d| d.len()).max().unwrap_or(0);
    let mut par = vec![vec![0u8; len]; m];
    for (i, d) in data.iter().enumerate() {
        let f = framed(d, len);
        for (j, p) in par.iter_mut().enumerate() { mul_add(p, &f, coef(j, i)); }
    }
    par
}

/// 補回缺的資料封包。data[i] = None 表示沒收到；par[j] = 收到的第 j 個同位封包。
/// 缺的數量 ≤ 收到的同位封包數就補得回來，回傳 true（data 全部填好）
pub fn recover(data: &mut [Option<Vec<u8>>], par: &[Option<Vec<u8>>]) -> bool {
    let miss: Vec<usize> = (0..data.len()).filter(|&i| data[i].is_none()).collect();
    if miss.is_empty() { return true; }
    let have: Vec<usize> = (0..par.len()).filter(|&j| par[j].is_some()).take(miss.len()).collect();
    if have.len() < miss.len() { return false; }
    let len = par[have[0]].as_ref().unwrap().len();
    if have.iter().any(|&j| par[j].as_ref().unwrap().len() != len) || len < 2 { return false; }
    let e = miss.len();
    // 右邊：同位封包減掉已收到的資料封包的貢獻
    let mut rhs: Vec<Vec<u8>> = have.iter().map(|&j| {
        let mut r = par[j].clone().unwrap();
        for (i, d) in data.iter().enumerate() {
            if let Some(d) = d { if d.len() + 2 > len { return Vec::new(); } mul_add(&mut r, &framed(d, len), coef(j, i)); }
        }
        r
    }).collect();
    if rhs.iter().any(|r| r.is_empty()) { return false; }
    // e×e 的 Cauchy 子矩陣：一定可逆。高斯消去，同步作用在右邊的位元組列上
    let mut a: Vec<Vec<u8>> = have.iter().map(|&j| miss.iter().map(|&i| coef(j, i)).collect()).collect();
    for c in 0..e {
        let Some(p) = (c..e).find(|&r| a[r][c] != 0) else { return false };
        a.swap(c, p);
        rhs.swap(c, p);
        let iv = inv(a[c][c]);
        for x in a[c].iter_mut() { *x = mul(*x, iv); }
        let row = std::mem::take(&mut rhs[c]);
        let mut row = row;
        for b in row.iter_mut() { *b = mul(*b, iv); }
        for r in 0..e {
            if r != c && a[r][c] != 0 {
                let f = a[r][c];
                let ac = a[c].clone();
                for (x, y) in a[r].iter_mut().zip(&ac) { *x ^= mul(f, *y); }
                mul_add(&mut rhs[r], &row, f);
            }
        }
        rhs[c] = row;
    }
    for (k, &i) in miss.iter().enumerate() {
        let r = &rhs[k];
        let n = (u16::from_le_bytes([r[0], r[1]]) as usize).min(len - 2);
        data[i] = Some(r[2..2 + n].to_vec());
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rnd(seed: &mut u64) -> u64 { *seed ^= *seed << 13; *seed ^= *seed >> 7; *seed ^= *seed << 17; *seed }

    #[test]
    fn recovers_any_m_losses() {
        let mut s = 0x1234_5678_9abc_def1u64;
        for k in 1..=GROUP {
            let m = parity_count(k);
            for _ in 0..40 {
                let pk: Vec<Vec<u8>> = (0..k).map(|i| {
                    let n = if i + 1 == k { (rnd(&mut s) % 1180) as usize + 1 } else { 1180 };
                    (0..n).map(|_| rnd(&mut s) as u8).collect()
                }).collect();
                let refs: Vec<&[u8]> = pk.iter().map(|v| v.as_slice()).collect();
                let par = encode(&refs, m);
                // 隨機掉 m 個（資料或同位都可能）
                let mut lost = std::collections::HashSet::new();
                while lost.len() < m { lost.insert((rnd(&mut s) % (k + m) as u64) as usize); }
                let mut d: Vec<Option<Vec<u8>>> = (0..k).map(|i| if lost.contains(&i) { None } else { Some(pk[i].clone()) }).collect();
                let p: Vec<Option<Vec<u8>>> = (0..m).map(|j| if lost.contains(&(k + j)) { None } else { Some(par[j].clone()) }).collect();
                assert!(recover(&mut d, &p), "k={k} m={m} lost={lost:?}");
                for i in 0..k { assert_eq!(d[i].as_ref().unwrap(), &pk[i], "k={k} i={i}"); }
            }
        }
    }

    /// 模擬隨機掉包：比較舊的 XOR（每 8 包配 1 包）和 Reed-Solomon，一張畫格能完整收到的比例
    #[test]
    fn loss_simulation() {
        let mut s = 0xdead_beef_1234_5678u64;
        for &frame_pk in &[3usize, 12, 40, 120] {
            for &loss in &[0.01f64, 0.03, 0.05, 0.10] {
                let (mut ok_none, mut ok_xor, mut ok_rs, mut ov_xor, mut ov_rs) = (0, 0, 0, 0, 0);
                let n = 4000;
                let lost = |s: &mut u64| (rnd(s) % 1_000_000) as f64 / 1e6 < loss;
                for _ in 0..n {
                    // 沒有 FEC
                    if (0..frame_pk).all(|_| !lost(&mut s)) { ok_none += 1; }
                    // XOR：每組 8 包 + 1 包同位，一組最多掉 1 包
                    let mut good = true;
                    for g in (0..frame_pk).step_by(8) {
                        let k = (frame_pk - g).min(8);
                        ov_xor += 1;
                        if (0..k + 1).filter(|_| lost(&mut s)).count() > 1 { good = false; }
                    }
                    if good { ok_xor += 1; }
                    // Reed-Solomon：每組 16 包 + parity_count 包
                    let mut good = true;
                    for g in (0..frame_pk).step_by(GROUP) {
                        let k = (frame_pk - g).min(GROUP);
                        let m = parity_count(k);
                        ov_rs += m;
                        if (0..k + m).filter(|_| lost(&mut s)).count() > m { good = false; }
                    }
                    if good { ok_rs += 1; }
                }
                println!("畫格 {frame_pk:3} 包、掉包 {:4.1}%：無 FEC {:5.1}%  XOR {:5.1}%（多送 {:4.1}%）  RS {:5.1}%（多送 {:4.1}%）",
                    loss * 100.0, ok_none as f64 * 100.0 / n as f64, ok_xor as f64 * 100.0 / n as f64, ov_xor as f64 * 100.0 / (n * frame_pk) as f64,
                    ok_rs as f64 * 100.0 / n as f64, ov_rs as f64 * 100.0 / (n * frame_pk) as f64);
            }
        }
    }

    #[test]
    fn too_many_losses_fail() {
        let pk = vec![vec![1u8; 100], vec![2u8; 100], vec![3u8; 50]];
        let refs: Vec<&[u8]> = pk.iter().map(|v| v.as_slice()).collect();
        let par = encode(&refs, 1);
        let mut d = vec![None, None, Some(pk[2].clone())];
        assert!(!recover(&mut d, &[Some(par[0].clone())]));
    }
}
