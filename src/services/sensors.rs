//! CPU temperature straight from the processor, the way Argus (Ray-lea/Argus) reads it: through the signed
//! PawnIO driver and PawnIO's own signed modules (namazso/PawnIO.Modules), no LibreHardwareMonitor.
//!
//! Windows lets only administrators talk to the driver, so a small helper does it: Settings → General →
//! CPU temperature → Set up copies FathNotch to Program Files (where only administrators can change it),
//! puts the modules next to it, and registers it to start at sign-in with full rights as
//! `FathNotch.exe --sensors`. The helper has no window; once a second it reads the temperature and puts it
//! in a small block of shared memory, which the app (not elevated) reads.
//!
//! Reading: Intel: TjMax (MSR 0x1A2, bits 23:16) minus the distance to it (package MSR 0x1B1 or, per core,
//! MSR 0x19C, bits 22:16). AMD Zen (family 17h and later): the SMN thermal register 0x59800, bits 31:21 in
//! 1/8 °C, 49 °C lower when its range bit (19) is set. These are the documented registers (Intel SDM Vol. 4,
//! AMD's PPRs, Linux coretemp / k10temp); the code is FathNotch's own.

use std::time::Duration;

use windows::core::{w, HSTRING};
use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows::Win32::System::Memory::{CreateFileMappingW, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadAffinityMask};
use windows::Win32::System::IO::DeviceIoControl;

/// The shared block: what the helper writes and the app reads.
#[repr(C)]
#[derive(Clone, Copy)]
struct Block {
    magic: u32,
    /// Temperature in °C, NaN when the CPU couldn't be read.
    cpu: f32,
    /// GetTickCount64 when written (the app ignores a block older than a few seconds: helper gone).
    at: u64,
}

const MAGIC: u32 = 0x4553_4E46; // "FNSE"
const NAME: windows::core::PCWSTR = w!("Local\\FathNotchSensors");

/// The CPU temperature the helper last shared, if it's running and could read it.
pub fn shared_cpu_temp() -> Option<f32> {
    unsafe {
        let map = OpenFileMappingW(FILE_MAP_READ.0, false, NAME).ok()?;
        let view = MapViewOfFile(map, FILE_MAP_READ, 0, 0, std::mem::size_of::<Block>());
        let out = if view.Value.is_null() {
            None
        } else {
            let b = std::ptr::read_volatile(view.Value as *const Block);
            let _ = UnmapViewOfFile(view);
            let fresh = GetTickCount64().saturating_sub(b.at) < 5_000;
            (b.magic == MAGIC && fresh && b.cpu.is_finite()).then_some(b.cpu)
        };
        let _ = CloseHandle(map);
        out
    }
}

/// True while a helper is sharing (even if it couldn't read the CPU).
pub fn helper_running() -> bool {
    unsafe {
        let Ok(map) = OpenFileMappingW(FILE_MAP_READ.0, false, NAME) else { return false };
        let view = MapViewOfFile(map, FILE_MAP_READ, 0, 0, std::mem::size_of::<Block>());
        let ok = !view.Value.is_null() && {
            let b = std::ptr::read_volatile(view.Value as *const Block);
            let _ = UnmapViewOfFile(view);
            b.magic == MAGIC && GetTickCount64().saturating_sub(b.at) < 5_000
        };
        let _ = CloseHandle(map);
        ok
    }
}

// ---------------------------------------------------------------- the helper (FathNotch.exe --sensors)

/// PawnIO's control codes: load a module, run one of its functions.
const LOAD: u32 = (41394 << 16) | (0x821 << 2);
const EXECUTE: u32 = (41394 << 16) | (0x841 << 2);

struct PawnIo(HANDLE);

impl Drop for PawnIo {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

impl PawnIo {
    /// Opens the driver and loads a (signed) module into this handle.
    fn open(module: &[u8]) -> Option<PawnIo> {
        unsafe {
            let h = CreateFileW(
                w!(r"\\?\GLOBALROOT\Device\PawnIO"),
                (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
            .ok()?;
            let p = PawnIo(h);
            let mut got = 0u32;
            DeviceIoControl(p.0, LOAD, Some(module.as_ptr() as *const _), module.len() as u32, None, 0, Some(&mut got), None).ok()?;
            Some(p)
        }
    }

    /// Runs `function` with one 64-bit argument; one 64-bit result.
    fn call(&self, function: &str, arg: u64) -> Option<u64> {
        // The request: the function name in 32 bytes (NUL padded), then the arguments.
        let mut req = [0u8; 40];
        let name = function.as_bytes();
        if name.len() >= 32 {
            return None;
        }
        req[..name.len()].copy_from_slice(name);
        req[32..40].copy_from_slice(&arg.to_le_bytes());
        let mut out = [0u64; 1];
        let mut got = 0u32;
        unsafe {
            DeviceIoControl(self.0, EXECUTE, Some(req.as_ptr() as *const _), req.len() as u32, Some(out.as_mut_ptr() as *mut _), 8, Some(&mut got), None).ok()?;
        }
        (got == 8).then_some(out[0])
    }
}

enum Cpu {
    Intel { io: PawnIo, package: bool, logical: usize },
    AmdZen { io: PawnIo },
}

fn cpuid(leaf: u32) -> (u32, u32, u32, u32) {
    let r = std::arch::x86_64::__cpuid(leaf);
    (r.eax, r.ebx, r.ecx, r.edx)
}

impl Cpu {
    fn open(dir: &std::path::Path) -> Option<Cpu> {
        let (_, b, c, d) = cpuid(0);
        let intel = (b, d, c) == (0x756e_6547, 0x4965_6e69, 0x6c65_746e); // "GenuineIntel"
        let amd = (b, d, c) == (0x6874_7541, 0x6974_6e65, 0x444d_4163); // "AuthenticAMD"
        let read = |name: &str| std::fs::read(dir.join(name)).ok();
        if intel {
            let io = PawnIo::open(&read("IntelMSR.bin")?)?;
            // Package thermal status exists when CPUID.06H:EAX bit 6 (PTM) is set.
            let package = cpuid(6).0 & (1 << 6) != 0;
            let logical = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).min(64);
            return Some(Cpu::Intel { io, package, logical });
        }
        if amd {
            let eax = cpuid(1).0;
            let base = (eax >> 8) & 0xF;
            let family = if base == 0xF { base + ((eax >> 20) & 0xFF) } else { base };
            if family >= 0x17 {
                return Some(Cpu::AmdZen { io: PawnIo::open(&read("AMDFamily17.bin")?)? });
            }
        }
        None
    }

    fn temp(&self) -> Option<f32> {
        match self {
            Cpu::Intel { io, package, logical } => {
                let tjmax = ((io.call("ioctl_read_msr", 0x1A2)? >> 16) & 0xFF) as f32;
                if !(50.0..=125.0).contains(&tjmax) {
                    return None;
                }
                let from = |v: u64| (v & (1 << 31) != 0).then(|| tjmax - ((v >> 16) & 0x7F) as f32);
                if *package {
                    if let Some(t) = io.call("ioctl_read_msr", 0x1B1).and_then(from) {
                        return Some(t);
                    }
                }
                // Per core (each core has its own MSR): the hottest, reading on each processor in turn.
                let mut best: Option<f32> = None;
                unsafe {
                    let me = GetCurrentThread();
                    for i in 0..*logical {
                        if SetThreadAffinityMask(me, 1usize << i) == 0 {
                            continue;
                        }
                        if let Some(t) = io.call("ioctl_read_msr", 0x19C).and_then(from) {
                            best = Some(best.map_or(t, |b: f32| b.max(t)));
                        }
                    }
                    let _ = SetThreadAffinityMask(me, usize::MAX);
                }
                best
            }
            Cpu::AmdZen { io } => {
                let v = io.call("ioctl_read_smn", 0x59800)? as u32;
                if v == 0 || v == u32::MAX {
                    return None;
                }
                let offset = if v & (1 << 19) != 0 { 49.0 } else { 0.0 };
                Some((v >> 21) as f32 * 0.125 - offset)
            }
        }
        .filter(|t| (-20.0..=150.0).contains(t))
    }
}

/// `FathNotch.exe --sensors`: shares the CPU temperature once a second, forever (started at sign-in).
pub fn run_helper() -> ! {
    // One helper at a time.
    let _one = unsafe { windows::Win32::System::Threading::CreateMutexW(None, true, w!("FathNotch.Sensors")) };
    if unsafe { windows::Win32::Foundation::GetLastError() } == windows::Win32::Foundation::ERROR_ALREADY_EXISTS {
        std::process::exit(0);
    }
    let dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("pawnio"))).unwrap_or_default();
    unsafe {
        // Readable by the signed-in user's unelevated app; written only here.
        let mut sd = PSECURITY_DESCRIPTOR::default();
        let _ = ConvertStringSecurityDescriptorToSecurityDescriptorW(&HSTRING::from("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GR;;;IU)(A;;GR;;;AU)"), SDDL_REVISION_1, &mut sd, None);
        let sa = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd.0, bInheritHandle: false.into() };
        let Ok(map) = CreateFileMappingW(INVALID_HANDLE_VALUE, Some(&sa), PAGE_READWRITE, 0, std::mem::size_of::<Block>() as u32, NAME) else {
            std::process::exit(1);
        };
        let view: MEMORY_MAPPED_VIEW_ADDRESS = MapViewOfFile(map, FILE_MAP_WRITE, 0, 0, std::mem::size_of::<Block>());
        if view.Value.is_null() {
            std::process::exit(1);
        }
        let mut cpu = None;
        let mut tries = 0u32;
        loop {
            // The driver may come up a little after sign-in: keep trying for a while.
            if cpu.is_none() && tries < 120 {
                tries += 1;
                cpu = Cpu::open(&dir);
            }
            let t = cpu.as_ref().and_then(|c| c.temp()).unwrap_or(f32::NAN);
            std::ptr::write_volatile(view.Value as *mut Block, Block { magic: MAGIC, cpu: t, at: GetTickCount64() });
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}
