//! Settings → General → "CPU temperature: Set up". Windows doesn't give apps the CPU's temperature (it sits in
//! processor registers only a kernel driver can read), so this sets up FathNotch's own sensor helper the way
//! Argus does it: the signed PawnIO driver and PawnIO's signed modules from their official GitHub releases,
//! FathNotch copied to Program Files with the modules beside it, and a sign-in task that starts it with
//! full rights as `FathNotch.exe --sensors` (services/sensors.rs). One administrator prompt now, none later;
//! it all runs in one elevated PowerShell script.

use std::sync::Mutex;

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;



static STATUS: Mutex<(bool, String)> = Mutex::new((false, String::new()));

/// (running now, last result text) for Settings.
pub fn status() -> (bool, String) {
    STATUS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn set(busy: bool, text: impl Into<String>) {
    *STATUS.lock().unwrap_or_else(|e| e.into_inner()) = (busy, text.into());
    crate::services::settings::update(|_| {}); // redraw Settings
}

const SCRIPT: &str = r#"param([string]$User, [string]$Result, [string]$Exe)
function Done($msg) { Set-Content -Path $Result -Value $msg -Encoding UTF8; exit }
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
$ProgressPreference = 'SilentlyContinue'
$tmp = Join-Path $env:TEMP 'fathnotch-cputemp'
New-Item -ItemType Directory -Force $tmp | Out-Null
$dest = Join-Path $env:ProgramFiles 'FathNotch'
function Get-File($url, $out) { try { Invoke-WebRequest -Uri $url -OutFile $out -UseBasicParsing -TimeoutSec 300; return (Test-Path $out) } catch { return $false } }
# 1. PawnIO: the signed driver that reads the processor's sensors (its official GitHub releases; winget as a fallback).
#    Already installed (by LibreHardwareMonitor, an earlier setup...): keep it.
$pawn = Join-Path $tmp 'PawnIO_setup.exe'
if (Get-Service PawnIO -ErrorAction SilentlyContinue) {
  Start-Service PawnIO -ErrorAction SilentlyContinue
} elseif (Get-File 'https://github.com/namazso/PawnIO.Setup/releases/latest/download/PawnIO_setup.exe' $pawn) {
  $p = Start-Process -FilePath $pawn -ArgumentList '-install', '-silent' -Wait -PassThru
  # 0 ok, 3010 ok (restart later), 183 / 1638: already installed.
  if (@(0, 3010, 183, 1638) -notcontains $p.ExitCode) { Done "error: PawnIO didn't install (code $($p.ExitCode))." }
} else {
  $winget = (Get-Command winget.exe -ErrorAction SilentlyContinue).Source
  if ($winget) { & $winget install --id namazso.PawnIO -e --silent --accept-source-agreements --accept-package-agreements --disable-interactivity | Out-Null }
  else { Done "error: couldn't download PawnIO. Check the internet connection and try again." }
}
# 2. PawnIO's signed modules (namazso/PawnIO.Modules, LGPL-2.1): the latest release, else a known one.
$zip = Join-Path $tmp 'modules.zip'
$url = $null
try { $rel = Invoke-RestMethod -Uri 'https://api.github.com/repos/namazso/PawnIO.Modules/releases/latest' -Headers @{ 'User-Agent' = 'FathNotch' } -TimeoutSec 30; $url = ($rel.assets | Where-Object { $_.name -like '*.zip' } | Select-Object -First 1).browser_download_url } catch {}
if (-not $url -or -not (Get-File $url $zip)) {
  if (-not (Get-File 'https://github.com/namazso/PawnIO.Modules/releases/download/0.2.12/release_0_2_12.zip' $zip)) { Done "error: couldn't download PawnIO's modules. Check the internet connection and try again." }
}
# 3. The helper: FathNotch itself in Program Files (only administrators can change it there), modules beside it.
Get-Process FathNotch -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$dest\*" } | Stop-Process -Force
Start-Sleep -Milliseconds 400
New-Item -ItemType Directory -Force (Join-Path $dest 'pawnio') | Out-Null
Copy-Item -LiteralPath $Exe -Destination (Join-Path $dest 'FathNotch.exe') -Force
Expand-Archive -Path $zip -DestinationPath (Join-Path $tmp 'modules') -Force
Copy-Item (Join-Path $tmp 'modules\*') (Join-Path $dest 'pawnio') -Recurse -Force
Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
if (-not (Test-Path (Join-Path $dest 'pawnio\IntelMSR.bin'))) { Done "error: PawnIO's modules are missing after the download." }
# 4. Start it at sign-in with full rights, without a prompt; and now.
$helper = Join-Path $dest 'FathNotch.exe'
$action = New-ScheduledTaskAction -Execute $helper -Argument '--sensors'
$trigger = New-ScheduledTaskTrigger -AtLogOn -User $User
$principal = New-ScheduledTaskPrincipal -UserId $User -LogonType Interactive -RunLevel Highest
$settings = New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -Priority 7
Register-ScheduledTask -TaskName 'FathNotch Sensors' -Action $action -Trigger $trigger -Principal $principal -Settings $settings -Force | Out-Null
Start-ScheduledTask -TaskName 'FathNotch Sensors'
Done "ok: $helper"
"#;

/// Runs the setup on a background thread (Windows shows one administrator prompt).
pub fn start() {
    if status().0 {
        return;
    }
    set(true, "Installing… (approve the administrator prompt)");
    crate::bg::spawn(|| {
        let text = match run() {
            Ok(t) => t,
            Err(e) => e,
        };
        set(false, text);
    });
}

fn run() -> Result<String, String> {
    let dir = std::env::temp_dir();
    let script = dir.join("fathnotch-cputemp-setup.ps1");
    let result = dir.join("fathnotch-cputemp-result.txt");
    std::fs::write(&script, SCRIPT).map_err(|e| format!("Couldn't prepare the setup: {e}"))?;
    let _ = std::fs::remove_file(&result);
    // The signed-in user (the task runs for them even if the prompt is answered with another account).
    let user = match (std::env::var("USERDOMAIN"), std::env::var("USERNAME")) {
        (Ok(d), Ok(u)) => format!("{d}\\{u}"),
        (_, Ok(u)) => u,
        _ => return Err("Couldn't tell who is signed in.".into()),
    };
    // The helper is a copy of this very build (the installed one when there is one).
    let exe = crate::services::settings::installed_exe().filter(|p| p.exists()).or_else(|| std::env::current_exe().ok()).ok_or("Couldn't find FathNotch.exe.")?;
    let params = format!(
        "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File \"{}\" -User \"{}\" -Result \"{}\" -Exe \"{}\"",
        script.display(),
        user,
        result.display(),
        exe.display()
    );
    let (verb, file, params) = (HSTRING::from("runas"), HSTRING::from("powershell.exe"), HSTRING::from(params));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    unsafe {
        if ShellExecuteExW(&mut info).is_err() {
            return Err("Cancelled: the administrator prompt was declined.".into());
        }
        if !info.hProcess.is_invalid() {
            // Downloads can take a few minutes on a slow connection.
            let done = WaitForSingleObject(info.hProcess, 15 * 60 * 1000) == WAIT_OBJECT_0;
            let _ = CloseHandle(info.hProcess);
            if !done {
                return Err("The setup is taking too long; it may still finish in the background.".into());
            }
        }
    }
    let out = std::fs::read_to_string(&result).unwrap_or_default();
    let out = out.trim().trim_start_matches('\u{feff}');
    let _ = std::fs::remove_file(&script);
    if let Some(path) = out.strip_prefix("ok:") {
        let _ = path;
        Ok("Set up. The sensor helper starts at sign-in with no window; the temperature appears in a few seconds.".into())
    } else if let Some(err) = out.strip_prefix("error:") {
        Err(err.trim().to_string())
    } else {
        Err("The setup didn't finish. Try again.".into())
    }
}
