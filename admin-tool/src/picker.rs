//! Native "open file" dialog for choosing a save.
//!
//! A browser file input never reveals a file's path, so the tool asks the
//! operating system's own dialog for it: PowerShell's `OpenFileDialog` on
//! Windows, `osascript` on macOS and `zenity` (else `kdialog`) elsewhere. The
//! starting folder is passed through an environment variable, never spliced
//! into a script.

use anyhow::{Result, bail};
use std::{path::Path, process::Command};

/// Shows the dialog and blocks until it closes. `Ok(None)` means cancelled.
pub fn choose_database(start: &Path) -> Result<Option<String>> {
    for mut command in commands(start) {
        match command.output() {
            Ok(out) => {
                let path = chosen(&String::from_utf8_lossy(&out.stdout));
                if path.is_none() && !cancelled(out.status.code()) {
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    bail!("The file dialog failed: {}", stderr.trim());
                }
                return Ok(path);
            }
            // Helper not installed: try the next one.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => bail!("Cannot open the file dialog: {e}"),
        }
    }
    bail!("No file dialog is available here; type the path instead")
}

/// Whether an exit with no path is a cancel. The Windows script exits 0 when
/// cancelled, so any other code there is a failure; zenity, kdialog and
/// osascript all exit 1 on cancel (and often print toolkit warnings).
fn cancelled(code: Option<i32>) -> bool {
    code == Some(0) || (cfg!(not(windows)) && code == Some(1))
}

/// The chosen path from the helper's output; empty output means cancelled.
fn chosen(stdout: &str) -> Option<String> {
    let path = stdout.lines().map(str::trim).find(|l| !l.is_empty())?;
    Some(path.to_string())
}

#[cfg(windows)]
fn commands(start: &Path) -> Vec<Command> {
    // UTF-8 output: the console code page would mangle non-ASCII paths.
    const SCRIPT: &str = "[Console]::OutputEncoding=[Text.Encoding]::UTF8;\
        Add-Type -AssemblyName System.Windows.Forms;\
        $o=New-Object System.Windows.Forms.Form -Property @{TopMost=$true};\
        $d=New-Object System.Windows.Forms.OpenFileDialog;\
        $d.Title='Choose a RE-KO database';\
        $d.Filter='SQLite database (*.db)|*.db|All files (*.*)|*.*';\
        $d.InitialDirectory=$env:REKO_PICK_DIR;\
        if($d.ShowDialog($o) -eq 'OK'){[Console]::Out.Write($d.FileName)}";
    let mut c = Command::new("powershell.exe");
    c.args(["-NoProfile", "-NonInteractive", "-STA", "-Command", SCRIPT])
        .env("REKO_PICK_DIR", start);
    // Keep PowerShell's own console window from flashing up.
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    vec![c]
}

#[cfg(target_os = "macos")]
fn commands(start: &Path) -> Vec<Command> {
    const SCRIPT: &str = "POSIX path of (choose file with prompt \"Choose a RE-KO database\" \
        default location (POSIX file (system attribute \"REKO_PICK_DIR\")))";
    let mut c = Command::new("osascript");
    c.args(["-e", SCRIPT]).env("REKO_PICK_DIR", start);
    vec![c]
}

#[cfg(all(unix, not(target_os = "macos")))]
fn commands(start: &Path) -> Vec<Command> {
    let mut dir = start.as_os_str().to_owned();
    dir.push("/");
    let mut zenity = Command::new("zenity");
    zenity
        .args([
            "--file-selection",
            "--title=Choose a RE-KO database",
            "--file-filter=SQLite database | *.db",
            "--file-filter=All files | *",
        ])
        .arg({
            let mut a = std::ffi::OsString::from("--filename=");
            a.push(&dir);
            a
        });
    let mut kdialog = Command::new("kdialog");
    kdialog
        .arg("--getopenfilename")
        .arg(start)
        .arg("*.db|SQLite database");
    vec![zenity, kdialog]
}

#[cfg(test)]
mod tests {
    use super::{cancelled, chosen};

    #[test]
    fn only_the_helpers_cancel_codes_count_as_cancel() {
        assert!(cancelled(Some(0)));
        assert_eq!(cancelled(Some(1)), cfg!(not(windows)));
        assert!(!cancelled(Some(2)));
        assert!(!cancelled(None));
    }

    #[test]
    fn cancelled_dialogs_return_nothing_and_paths_are_trimmed() {
        assert_eq!(chosen(""), None);
        assert_eq!(chosen("  \r\n"), None);
        assert_eq!(
            chosen("C:\\saves\\my save.db\r\n").as_deref(),
            Some("C:\\saves\\my save.db")
        );
        assert_eq!(chosen("\n/home/a/b.db\n").as_deref(), Some("/home/a/b.db"));
    }
}
