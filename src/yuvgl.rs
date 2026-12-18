//! 串流畫面用顯示卡轉色：Mac 硬體解碼輸出 NV12（亮度一面、色度半解析度一面），
//! 直接上傳成兩張貼圖，由著色器轉成 RGB 畫出來。比在 CPU 轉成 RGBA 再上傳少掉轉色、上傳量也只剩 3/8。
use eframe::egui;
use eframe::egui_glow;
use eframe::glow::{self, HasContext};
use std::sync::{Arc, Mutex};

struct Gl {
    prog: glow::Program,
    vao: glow::VertexArray,
    ty: glow::Texture,
    tuv: glow::Texture,
    size: (usize, usize),
}

#[derive(Default)]
struct State {
    gl: Option<Gl>,
    /// 等著上傳的新畫格（寬、高、NV12 位元組）
    pending: Option<(usize, usize, Vec<egui::Color32>)>,
    /// 完整範圍（0～255）；否則影像範圍（16～235）
    full: bool,
    /// 上傳完的舊緩衝，還給解碼端重用
    spare: Option<Vec<egui::Color32>>,
    /// 上次上傳花的時間（毫秒）
    up_ms: f32,
}

#[derive(Clone, Default)]
pub struct YuvView { st: Arc<Mutex<State>> }

const VS: &str = r#"
out vec2 uv;
void main() {
    // 四個頂點蓋滿整個視區（不用頂點資料）
    vec2 p = vec2(float(gl_VertexID & 1), float((gl_VertexID >> 1) & 1));
    uv = vec2(p.x, 1.0 - p.y);
    gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}
"#;

const FS: &str = r#"
in vec2 uv;
out vec4 color;
uniform sampler2D ty;
uniform sampler2D tuv;
uniform int full;
void main() {
    // H.264 的色度取樣點在每兩個像素的左邊那個上（不是中間）：往右挪半個亮度像素再取，文字邊緣才不會有彩邊
    vec2 cuv = uv + vec2(0.5 / float(textureSize(ty, 0).x), 0.0);
    float yr = texture(ty, uv).r;
    vec2 c = texture(tuv, cuv).rg - 128.0 / 255.0;
    vec3 rgb;
    if (full == 1) {
        // BT.601 完整範圍
        rgb = vec3(yr + 1.402 * c.y, yr - 0.344136 * c.x - 0.714136 * c.y, yr + 1.772 * c.x);
    } else {
        // BT.601 影像範圍（16～235）
        float y = (yr - 16.0 / 255.0) * 1.164383;
        rgb = vec3(y + 1.596027 * c.y, y - 0.391762 * c.x - 0.812968 * c.y, y + 2.017232 * c.x);
    }
    color = vec4(clamp(rgb, 0.0, 1.0), 1.0);
}
"#;

impl YuvView {
    /// 交一張新的 NV12 畫格；回傳可以重用的舊緩衝
    pub fn set(&self, w: usize, h: usize, full: bool, px: Vec<egui::Color32>) -> Option<Vec<egui::Color32>> {
        let mut s = self.st.lock().unwrap();
        s.full = full;
        let old = s.pending.replace((w, h, px)).map(|p| p.2);
        old.or_else(|| s.spare.take())
    }

    pub fn up_ms(&self) -> f32 { self.st.lock().unwrap().up_ms }

    /// 在 rect 裡畫出最新的畫格
    pub fn paint(&self, painter: &egui::Painter, rect: egui::Rect) {
        let st = self.st.clone();
        let cb = egui_glow::CallbackFn::new(move |info, p| {
            let gl = p.gl();
            let mut guard = st.lock().unwrap();
            let s = &mut *guard;
            unsafe {
                if s.gl.is_none() { s.gl = create(gl, "#version 330 core"); }
                let Some(g) = s.gl.as_mut() else { return };
                if let Some((w, h, px)) = s.pending.take() {
                    let t = std::time::Instant::now();
                    upload(gl, g, w, h, &px);
                    s.up_ms = t.elapsed().as_secs_f32() * 1000.0;
                    s.spare = Some(px);
                }
                let Some(g) = s.gl.as_ref() else { return };
                if g.size.0 == 0 { return; }
                let v = info.viewport_in_pixels();
                gl.viewport(v.left_px, v.from_bottom_px, v.width_px, v.height_px);
                gl.use_program(Some(g.prog));
                gl.bind_vertex_array(Some(g.vao));
                gl.active_texture(glow::TEXTURE0);
                gl.bind_texture(glow::TEXTURE_2D, Some(g.ty));
                gl.active_texture(glow::TEXTURE1);
                gl.bind_texture(glow::TEXTURE_2D, Some(g.tuv));
                gl.uniform_1_i32(gl.get_uniform_location(g.prog, "ty").as_ref(), 0);
                gl.uniform_1_i32(gl.get_uniform_location(g.prog, "tuv").as_ref(), 1);
                gl.uniform_1_i32(gl.get_uniform_location(g.prog, "full").as_ref(), s.full as i32);
                gl.disable(glow::BLEND);
                gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
                gl.active_texture(glow::TEXTURE0);
            }
        });
        painter.add(egui::PaintCallback { rect, callback: Arc::new(cb) });
    }
}

unsafe fn create(gl: &glow::Context, ver: &str) -> Option<Gl> {
    let prog = gl.create_program().ok()?;
    let mut shaders = vec![];
    for (ty, src) in [(glow::VERTEX_SHADER, VS), (glow::FRAGMENT_SHADER, FS)] {
        let sh = gl.create_shader(ty).ok()?;
        gl.shader_source(sh, &format!("{ver}\n{src}"));
        gl.compile_shader(sh);
        if !gl.get_shader_compile_status(sh) { eprintln!("yuv shader: {}", gl.get_shader_info_log(sh)); return None; }
        gl.attach_shader(prog, sh);
        shaders.push(sh);
    }
    gl.link_program(prog);
    if !gl.get_program_link_status(prog) { eprintln!("yuv link: {}", gl.get_program_info_log(prog)); return None; }
    for sh in shaders { gl.detach_shader(prog, sh); gl.delete_shader(sh); }
    let vao = gl.create_vertex_array().ok()?;
    let mk = || -> Option<glow::Texture> {
        let t = gl.create_texture().ok()?;
        gl.bind_texture(glow::TEXTURE_2D, Some(t));
        for (k, v) in [(glow::TEXTURE_MIN_FILTER, glow::LINEAR), (glow::TEXTURE_MAG_FILTER, glow::LINEAR), (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE), (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE)] {
            gl.tex_parameter_i32(glow::TEXTURE_2D, k, v as i32);
        }
        Some(t)
    };
    let (ty, tuv) = (mk()?, mk()?);
    Some(Gl { prog, vao, ty, tuv, size: (0, 0) })
}

unsafe fn upload(gl: &glow::Context, g: &mut Gl, w: usize, h: usize, px: &[egui::Color32]) {
    let bytes = std::slice::from_raw_parts(px.as_ptr() as *const u8, px.len() * 4);
    let (cw, ch) = ((w + 1) / 2, (h + 1) / 2);
    if bytes.len() < w * h + cw * 2 * ch { return; }
    let (y, uv) = bytes.split_at(w * h);
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
    gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
    let new = g.size != (w, h);
    for (t, fmt, tw, th, data) in [(g.ty, glow::RED, w, h, y), (g.tuv, glow::RG, cw, ch, &uv[..cw * 2 * ch])] {
        gl.bind_texture(glow::TEXTURE_2D, Some(t));
        let ifmt = if fmt == glow::RED { glow::R8 } else { glow::RG8 };
        if new {
            gl.tex_image_2d(glow::TEXTURE_2D, 0, ifmt as i32, tw as i32, th as i32, 0, fmt, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(data)));
        } else {
            gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, tw as i32, th as i32, fmt, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(data)));
        }
    }
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
    g.size = (w, h);
}
