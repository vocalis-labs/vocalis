//! Start with Windows. Windows starts the programs in its Run list one at a
//! time and waits about 30 seconds for each, so a Run entry far down the list
//! starts minutes after sign-in (#103). A Task Scheduler task with an "at log
//! on" trigger for this user starts at once, needs no admin rights and runs
//! with the user's normal rights.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Name of the task in Task Scheduler's library.
pub const TASK: &str = "Vocalis";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// The task: when `user` signs in, start `exe --hidden` a few seconds later,
/// with normal rights and priority, on battery too and with no time limit
/// (Task Scheduler would otherwise stop it after three days).
pub fn task_xml(user: &str, exe: &Path) -> String {
    let user = escape(user);
    let exe_s = escape(&exe.display().to_string());
    let dir = escape(
        &exe.parent()
            .map(|d| d.display().to_string())
            .unwrap_or_default(),
    );
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Starts Vocalis in the tray when you sign in. Turn it off in Vocalis: Settings, Start with Windows.</Description></RegistrationInfo>
  <Triggers>
    <LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId><Delay>PT3S</Delay></LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>false</AllowHardTerminate>
    <StartWhenAvailable>false</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <IdleSettings><StopOnIdleEnd>false</StopOnIdleEnd><RestartOnIdle>false</RestartOnIdle></IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>4</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec><Command>"{exe_s}"</Command><Arguments>--hidden</Arguments><WorkingDirectory>{dir}</WorkingDirectory></Exec>
  </Actions>
</Task>
"#
    )
}

fn schtasks() -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    PathBuf::from(root).join("System32").join("schtasks.exe")
}

fn run(args: &[&std::ffi::OsStr]) -> Result<(), String> {
    let out = Command::new(schtasks())
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// Creates (or updates, so it follows the exe if it moved) the sign-in task.
pub fn enable(exe: &Path) -> Result<(), String> {
    let (Ok(domain), Ok(name)) = (std::env::var("USERDOMAIN"), std::env::var("USERNAME")) else {
        return Err("no user name".into());
    };
    let xml = task_xml(&format!("{domain}\\{name}"), exe);
    let file = std::env::temp_dir().join(format!("vocalis-task-{}.xml", std::process::id()));
    // schtasks reads the file as UTF-16, as its header says.
    let mut bytes = vec![0xFF, 0xFE];
    bytes.extend(xml.encode_utf16().flat_map(u16::to_le_bytes));
    std::fs::write(&file, bytes).map_err(|e| e.to_string())?;
    let done = run(&[
        "/Create".as_ref(),
        "/TN".as_ref(),
        TASK.as_ref(),
        "/XML".as_ref(),
        file.as_os_str(),
        "/F".as_ref(),
    ]);
    let _ = std::fs::remove_file(&file);
    done
}

/// Removes the sign-in task. Not having one is fine.
pub fn disable() {
    let _ = run(&[
        "/Delete".as_ref(),
        "/TN".as_ref(),
        TASK.as_ref(),
        "/F".as_ref(),
    ]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_task_starts_vocalis_hidden_at_sign_in_with_normal_rights() {
        let x = task_xml(
            r"PC\Tom & Jerry",
            Path::new(r"C:\Users\Tom & Jerry\AppData\Local\Vocalis\vocalis.exe"),
        );
        assert!(x.contains("<LogonTrigger>"));
        assert!(x.contains(r"<UserId>PC\Tom &amp; Jerry</UserId>"));
        assert!(!x.contains("Tom & Jerry"), "names are escaped");
        assert!(x.contains(
            r#"<Command>"C:\Users\Tom &amp; Jerry\AppData\Local\Vocalis\vocalis.exe"</Command>"#
        ));
        assert!(x.contains("<Arguments>--hidden</Arguments>"));
        assert!(x.contains(
            r"<WorkingDirectory>C:\Users\Tom &amp; Jerry\AppData\Local\Vocalis</WorkingDirectory>"
        ));
        assert!(x.contains("<RunLevel>LeastPrivilege</RunLevel>"));
        // No three-day limit, not below-normal priority, and laptops too.
        assert!(x.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
        assert!(x.contains("<Priority>4</Priority>"));
        assert!(x.contains("<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>"));
        assert!(x.contains("<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>"));
    }
}
