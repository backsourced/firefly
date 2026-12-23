//! Gamepads. Linux: read evdev devices (/dev/input/event*) directly — no extra libraries,
//! hot-plug by rescanning every two seconds. Devices need to be readable by the user (desktop
//! sessions grant this for game controllers). Other platforms: no gamepads yet (count is 0).

use super::input::Pad;

#[cfg(target_os = "linux")]
mod imp {
    use super::Pad;
    use std::ffi::CString;
    use std::time::{Duration, Instant};

    extern "C" {
        fn open(path: *const std::ffi::c_char, flags: i32, ...) -> i32;
        fn close(fd: i32) -> i32;
        fn read(fd: i32, buf: *mut std::ffi::c_void, n: usize) -> isize;
        fn ioctl(fd: i32, req: u64, ...) -> i32;
    }
    const O_RDONLY: i32 = 0;
    const O_NONBLOCK: i32 = 0o4000;
    const O_CLOEXEC: i32 = 0o2000000;

    fn ioc_read(nr: u64, size: u64) -> u64 {
        (2u64 << 30) | (size << 16) | ((b'E' as u64) << 8) | nr
    }

    struct Dev {
        path: String,
        fd: i32,
        // per absolute axis: (min, max)
        abs: [(i32, i32); 64],
    }

    pub struct Pads {
        devs: Vec<Dev>,
        last_scan: Option<Instant>,
    }

    impl Drop for Pads {
        fn drop(&mut self) {
            for d in &self.devs {
                unsafe { close(d.fd) };
            }
        }
    }

    fn bit(bits: &[u8], n: usize) -> bool {
        bits.get(n / 8).is_some_and(|b| b & (1 << (n % 8)) != 0)
    }

    fn probe(path: &str) -> Option<(Dev, String)> {
        let c = CString::new(path).ok()?;
        let fd = unsafe { open(c.as_ptr(), O_RDONLY | O_NONBLOCK | O_CLOEXEC) };
        if fd < 0 {
            return None;
        }
        let mut keys = [0u8; 96];
        // EVIOCGBIT(EV_KEY = 1)
        let ok = unsafe { ioctl(fd, ioc_read(0x20 + 1, keys.len() as u64), keys.as_mut_ptr()) } >= 0;
        // BTN_GAMEPAD/BTN_SOUTH = 0x130, BTN_JOYSTICK = 0x120
        if !ok || !(bit(&keys, 0x130) || bit(&keys, 0x120)) {
            unsafe { close(fd) };
            return None;
        }
        let mut name = [0u8; 128];
        unsafe { ioctl(fd, ioc_read(0x06, name.len() as u64), name.as_mut_ptr()) };
        let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
        let name = String::from_utf8_lossy(&name[..end]).into_owned();
        let mut dev = Dev { path: path.to_string(), fd, abs: [(0, 0); 64] };
        for a in 0..64u64 {
            let mut info = [0i32; 6];
            // EVIOCGABS(a): struct input_absinfo (6 x i32)
            if unsafe { ioctl(fd, ioc_read(0x40 + a, 24), info.as_mut_ptr()) } >= 0 {
                dev.abs[a as usize] = (info[1], info[2]);
            }
        }
        Some((dev, name))
    }

    impl Pads {
        pub fn new() -> Pads {
            Pads { devs: Vec::new(), last_scan: None }
        }

        fn scan(&mut self, pads: &mut Vec<Pad>) {
            let Ok(rd) = std::fs::read_dir("/dev/input") else { return };
            let mut paths: Vec<String> = rd.filter_map(|e| e.ok()).map(|e| e.path().to_string_lossy().into_owned()).filter(|p| p.contains("/event")).collect();
            paths.sort();
            for p in paths {
                if self.devs.iter().any(|d| d.path == p) {
                    continue;
                }
                if let Some((dev, name)) = probe(&p) {
                    self.devs.push(dev);
                    pads.push(Pad { name, connected: true, ..Default::default() });
                }
            }
        }

        /// Read pending events into `pads` (index i = i-th device opened; a pad that is
        /// unplugged stays in the list with `connected = false`).
        pub fn poll(&mut self, pads: &mut Vec<Pad>, base: usize) {
            if self.last_scan.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
                self.last_scan = Some(Instant::now());
                // pads below `base` are virtual (scripted) pads
                let mut mine: Vec<Pad> = pads.drain(base..).collect();
                self.scan(&mut mine);
                pads.extend(mine);
            }
            for (i, d) in self.devs.iter_mut().enumerate() {
                let Some(pad) = pads.get_mut(base + i) else { continue };
                if d.fd < 0 {
                    continue;
                }
                let mut buf = [0u8; 24 * 64];
                loop {
                    let n = unsafe { read(d.fd, buf.as_mut_ptr().cast(), buf.len()) };
                    if n <= 0 {
                        if n == 0 || std::io::Error::last_os_error().raw_os_error() == Some(19) {
                            // ENODEV: unplugged
                            unsafe { close(d.fd) };
                            d.fd = -1;
                            pad.connected = false;
                        }
                        break;
                    }
                    for ev in buf[..n as usize].chunks_exact(24) {
                        let ty = u16::from_ne_bytes([ev[16], ev[17]]);
                        let code = u16::from_ne_bytes([ev[18], ev[19]]) as usize;
                        let val = i32::from_ne_bytes([ev[20], ev[21], ev[22], ev[23]]);
                        match ty {
                            1 => {
                                let b = match code {
                                    0x130 => 0,
                                    0x131 => 1,
                                    0x133 => 2,
                                    0x134 => 3,
                                    0x136 => 4,
                                    0x137 => 5,
                                    0x138 => 6,
                                    0x139 => 7,
                                    0x13a => 8,
                                    0x13b => 9,
                                    0x13c => 10,
                                    0x13d => 11,
                                    0x13e => 12,
                                    0x220 => 13,
                                    0x221 => 14,
                                    0x222 => 15,
                                    0x223 => 16,
                                    _ => continue,
                                };
                                pad.set_button(b, val != 0);
                            }
                            3 => {
                                let (lo, hi) = d.abs.get(code).copied().unwrap_or((0, 0));
                                let norm = |v: i32| if hi > lo { (v - lo) as f32 / (hi - lo) as f32 } else { 0.0 };
                                match code {
                                    0 | 1 | 3 | 4 => {
                                        let a = match code {
                                            0 => 0,
                                            1 => 1,
                                            3 => 2,
                                            _ => 3,
                                        };
                                        let mut v = norm(val) * 2.0 - 1.0;
                                        if v.abs() < 0.08 {
                                            v = 0.0; // dead zone
                                        }
                                        pad.axes[a] = v.clamp(-1.0, 1.0);
                                    }
                                    2 | 5 => {
                                        let a = if code == 2 { 4 } else { 5 };
                                        pad.axes[a] = norm(val).clamp(0.0, 1.0);
                                        pad.set_button(if code == 2 { 6 } else { 7 }, pad.axes[a] > 0.5);
                                    }
                                    0x10 => {
                                        pad.set_button(15, val < 0);
                                        pad.set_button(16, val > 0);
                                    }
                                    0x11 => {
                                        pad.set_button(13, val < 0);
                                        pad.set_button(14, val > 0);
                                    }
                                    _ => {}
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use super::Pad;
    pub struct Pads;
    impl Pads {
        pub fn new() -> Pads {
            Pads
        }
        pub fn poll(&mut self, _pads: &mut Vec<Pad>, _base: usize) {}
    }
}

pub use imp::Pads;
