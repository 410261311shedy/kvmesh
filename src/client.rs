// 被控端：接受主控端連線，注入鍵鼠
use crate::core::*;
use crate::files;
use crate::plat;
use std::io::BufReader;
use std::net::{IpAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

static GEN: AtomicU64 = AtomicU64::new(0);

pub fn start(shared: Shared) -> Result<(), String> {
    let l = TcpListener::bind(("0.0.0.0", CTRL_PORT)).map_err(|e| format!("控制埠 {CTRL_PORT} 綁定失敗：{e}"))?;
    let inj = Arc::new(Mutex::new(plat::Injector::new()));
    let sh = shared.clone();
    spawn(move || {
        for s in l.incoming().flatten() {
            let sh = sh.clone();
            let inj = inj.clone();
            spawn(move || {
                let ip = s.peer_addr().map(|a| a.ip()).unwrap_or(IpAddr::from([0, 0, 0, 0]));
                if let Err(e) = handle(&sh, s, &inj, ip) { sh.log(format!("主控端 {ip} 連線結束：{e}")); }
                if let Ok(mut i) = inj.lock() { i.release_all(); }
            });
        }
    });
    start_discovery(shared, Arc::new(|_, _, _| {}));
    Ok(())
}

fn handle(shared: &Shared, mut s: TcpStream, inj: &Mutex<plat::Injector>, ip: IpAddr) -> std::io::Result<()> {
    let my_gen = GEN.fetch_add(1, Ordering::SeqCst) + 1;
    s.set_nodelay(true)?;
    let mut r = BufReader::new(s.try_clone()?);
    let trusted = is_trusted(shared, ip);
    let challenge = if trusted { None } else { Some(nonce()) };
    let (w, h) = plat::screen_size();
    let name = shared.lock().cfg.name.clone();
    send_msg(&mut s, &Msg::Hello { name, os: this_os().into(), w, h, challenge: challenge.clone() })?;
    if let Some(n) = challenge {
        let pin = shared.lock().cfg.pin.clone();
        match read_msg(&mut r)? {
            Msg::Auth { mac } if mac == hmac_hex(&pin, &n) => {}
            _ => {
                let _ = send_msg(&mut s, &Msg::Deny);
                shared.log(format!("拒絕 {ip}：配對碼不符"));
                return Ok(());
            }
        }
    }
    send_msg(&mut s, &Msg::Ok)?;
    shared.log(format!("主控端已連入：{ip}{}", if trusted { "（Tailscale／信任）" } else { "（已驗證配對碼）" }));
    let wr = Arc::new(Mutex::new(s));
    loop {
        let m = read_msg(&mut r)?;
        if GEN.load(Ordering::SeqCst) != my_gen { return Ok(()); } // 被新連線取代
        let mut i = inj.lock().unwrap();
        match m {
            Msg::Pos { x, y } => i.mouse_to(x, y),
            Msg::Btn { b, down } => i.button(b, down),
            Msg::Wheel { dx, dy } => i.wheel(dx, dy),
            Msg::Key { vk, down } => i.key(vk, down),
            Msg::Clip { text } => files::set_text(&text),
            Msg::Enter => { shared.lock().active = Some("本機".into()); shared.repaint(); }
            Msg::Leave { to_ip } => {
                i.release_all();
                shared.lock().active = None;
                shared.repaint();
                if let Some(t) = files::take_text_if_changed(shared) {
                    let _ = send_msg(&mut wr.lock().unwrap(), &Msg::Clip { text: t });
                }
                let target = to_ip.and_then(|t| t.parse().ok()).unwrap_or(ip);
                files::on_leave(shared.clone(), target);
            }
            _ => {}
        }
    }
}
