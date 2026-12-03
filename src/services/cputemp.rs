//! Settings → General → "CPU temperature: Set up". Windows doesn't give apps the CPU's temperature (most
//! Intel and many AMD chips report it only through a kernel driver), so this installs LibreHardwareMonitor
//! (free, open source) and its signed PawnIO driver straight from their official GitHub releases (winget
//! only as a fallback, so it works on any Windows 10/11 PC), sets it to start hidden in the tray with
//! its web server on this PC only (127.0.0.1:8085, which FathNotch reads), and registers it to start at
//! sign-in with full rights (as its own "Run on Windows startup" does), so there's one administrator
//! prompt now and none later. It all runs in one elevated PowerShell script.

use std::sync::Mutex;

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

use crate::services::hwmon::LHM_PORT;

static STATUS: Mutex<(bool, String)> = Mutex::new((false, String::new()));

/// (running now, last result text) for Settings.
pub fn status() -> (bool, String) {
    STATUS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn set(busy: bool, text: impl Into<String>) {
    *STATUS.lock().unwrap_or_else(|e| e.into_inner()) = (busy, text.into());
    crate::services::settings::update(|_| {}); // redraw Settings
}

const SCRIPT: &str = r#"param([string]$User, [string]$Result, [int]$Port)
function Done($msg) { Set-Content -Path $Result -Value $msg -Encoding UTF8; exit }
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
$ProgressPreference = 'SilentlyContinue'
$tmp = Join-Path $env:TEMP 'fathnotch-cputemp'
New-Item -ItemType Directory -Force $tmp | Out-Null
$dest = Join-Path $env:ProgramFiles 'LibreHardwareMonitor'
function Get-File($url, $out) { try { Invoke-WebRequest -Uri $url -OutFile $out -UseBasicParsing -TimeoutSec 300; return (Test-Path $out) } catch { return $false } }
# 1. PawnIO: the signed driver LibreHardwareMonitor reads the CPU with (from its official GitHub releases).
$pawn = Join-Path $tmp 'PawnIO_setup.exe'
if (Get-File 'https://github.com/namazso/PawnIO.Setup/releases/latest/download/PawnIO_setup.exe' $pawn) {
  $p = Start-Process -FilePath $pawn -ArgumentList '-install', '-silent' -Wait -PassThru
  if ($p.ExitCode -ne 0 -and $p.ExitCode -ne 3010) { Done "error: PawnIO didn't install (code $($p.ExitCode))." }
}
# 2. LibreHardwareMonitor (portable zip from its official GitHub releases) into Program Files.
$zip = Join-Path $tmp 'LibreHardwareMonitor.zip'
$got = Get-File 'https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/releases/latest/download/LibreHardwareMonitor.zip' $zip
if ($got) {
  Get-Process LibreHardwareMonitor -ErrorAction SilentlyContinue | Stop-Process -Force
  Start-Sleep -Milliseconds 500
  Expand-Archive -Path $zip -DestinationPath $dest -Force
  Get-ChildItem $dest -Recurse -File | Unblock-File -ErrorAction SilentlyContinue
}
# Without the download (blocked, offline mirror…), winget is the fallback when the PC has it.
if (-not $got) {
  $winget = (Get-Command winget.exe -ErrorAction SilentlyContinue).Source
  if (-not $winget) { $winget = Join-Path $env:LOCALAPPDATA 'Microsoft\WindowsApps\winget.exe' }
  if (Test-Path $winget) {
    & $winget install --id namazso.PawnIO -e --silent --accept-source-agreements --accept-package-agreements --disable-interactivity | Out-Null
    & $winget install --id LibreHardwareMonitor.LibreHardwareMonitor -e --silent --accept-source-agreements --accept-package-agreements --disable-interactivity | Out-Null
  }
}
Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
$roots = @($dest, "$env:LOCALAPPDATA\Microsoft\WinGet\Packages", "$env:ProgramFiles\WinGet\Packages", "${env:ProgramFiles(x86)}\WinGet\Packages")
$exe = Get-ChildItem -Path $roots -Filter LibreHardwareMonitor.exe -Recurse -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $exe) { Done "error: couldn't download LibreHardwareMonitor. Check the internet connection and try again." }
# Its settings: start hidden in the tray, web server on this PC only.
$cfg = [IO.Path]::ChangeExtension($exe.FullName, '.config')
$xml = New-Object xml
if (Test-Path $cfg) { try { $xml.Load($cfg) } catch { $xml = New-Object xml } }
if (-not $xml.DocumentElement) { $xml.LoadXml('<?xml version="1.0" encoding="utf-8"?><configuration><appSettings /></configuration>') }
$app = $xml.DocumentElement.SelectSingleNode('appSettings')
if (-not $app) { $app = $xml.CreateElement('appSettings'); $xml.DocumentElement.AppendChild($app) | Out-Null }
$want = @{ startMinMenuItem = 'true'; minTrayMenuItem = 'true'; minCloseMenuItem = 'true'; runWebServerMenuItem = 'true'; listenerIp = '127.0.0.1'; listenerPort = "$Port" }
foreach ($k in $want.Keys) {
  $n = $app.SelectSingleNode("add[@key='$k']")
  if (-not $n) { $n = $xml.CreateElement('add'); $n.SetAttribute('key', $k); $app.AppendChild($n) | Out-Null }
  $n.SetAttribute('value', $want[$k])
}
$xml.Save($cfg)
# Start at sign-in with full rights, no prompt (the same task LibreHardwareMonitor's own option makes).
$action = New-ScheduledTaskAction -Execute $exe.FullName
$trigger = New-ScheduledTaskTrigger -AtLogOn -User $User
$principal = New-ScheduledTaskPrincipal -UserId $User -LogonType Interactive -RunLevel Highest
$settings = New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
Register-ScheduledTask -TaskName 'LibreHardwareMonitor' -Action $action -Trigger $trigger -Principal $principal -Settings $settings -Force | Out-Null
Get-Process LibreHardwareMonitor -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 500
Start-ScheduledTask -TaskName 'LibreHardwareMonitor'
Done "ok: $($exe.FullName)"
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
    let params = format!(
        "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File \"{}\" -User \"{}\" -Result \"{}\" -Port {}",
        script.display(),
        user,
        result.display(),
        LHM_PORT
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
            // winget can take a few minutes on a slow connection.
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
        Ok("Set up. LibreHardwareMonitor runs hidden in the tray and starts at sign-in; the temperature appears in a few seconds.".into())
    } else if let Some(err) = out.strip_prefix("error:") {
        Err(err.trim().to_string())
    } else {
        Err("The setup didn't finish. Try again, or install LibreHardwareMonitor yourself and turn on its Web server.".into())
    }
}
