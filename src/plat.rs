// 平台抽象：本機輸入事件
#[derive(Clone, Copy, Debug)]
pub enum Ev {
    Move { x: i32, y: i32, dx: i32, dy: i32 },
    Btn { b: u8, down: bool },
    Wheel { dx: i32, dy: i32 },
    Key { vk: u16, down: bool },
}

#[cfg(target_os = "macos")]
pub use crate::plat_mac::*;
#[cfg(windows)]
pub use crate::plat_win::*;
