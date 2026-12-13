//! Hardware → RAM → Boost: asks every app FathNotch may touch (the signed-in user's own, no
//! administrator needed) to hand back the memory it isn't using right now (Windows' EmptyWorkingSet,
//! what "memory cleaners" do). Pages an app needs again come back on their own; nothing is closed.

use std::sync::Mutex;
use std::time::Instant;

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::ProcessStatus::{EmptyWorkingSet, EnumProcesses};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA};

/// (running, last result: bytes freed and when).
static STATE: Mutex<(bool, Option<(u64, Instant)>)> = Mutex::new((false, None));

fn available() -> u64 {
    let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    unsafe {
        let _ = GlobalMemoryStatusEx(&mut m);
    }
    m.ullAvailPhys
}

/// Starts a boost in the background (ignored while one runs).
pub fn boost() {
    {
        let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
        if s.0 {
            return;
        }
        s.0 = true;
    }
    crate::bg::spawn(|| {
        let before = available();
        let mut pids = vec![0u32; 4096];
        let mut got = 0u32;
        unsafe {
            if EnumProcesses(pids.as_mut_ptr(), (pids.len() * 4) as u32, &mut got).is_ok() {
                for &pid in &pids[..(got as usize / 4).min(pids.len())] {
                    if pid == 0 {
                        continue;
                    }
                    if let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA, false, pid) {
                        let _ = EmptyWorkingSet(h);
                        let _ = CloseHandle(h);
                    }
                }
            }
        }
        // Give Windows a moment to put the pages back on its free lists.
        std::thread::sleep(std::time::Duration::from_millis(600));
        let freed = available().saturating_sub(before);
        *STATE.lock().unwrap_or_else(|e| e.into_inner()) = (false, Some((freed, Instant::now())));
        crate::services::settings::update(|_| {}); // redraw
    });
}

/// Running now, and the last result while it's recent (6 s): bytes freed.
pub fn status() -> (bool, Option<u64>) {
    let s = STATE.lock().unwrap_or_else(|e| e.into_inner());
    (s.0, s.1.filter(|(_, at)| at.elapsed().as_secs() < 6).map(|(b, _)| b))
}
