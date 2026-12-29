//! The services as tasks of Task Scheduler that start when the user logs
//! on. A user can add them for their own logon without an administrator.
//!
//! This program is one of the console, and a task that ran it would open
//! a window at each logon. So a task runs the console host of Windows
//! without a window, and that runs this program. The console host ends
//! once it has done so, and Task Scheduler then takes the task to have
//! ended. So whether a service runs is not asked of Task Scheduler: the
//! service keeps its process id in a file, and a process of Gage that runs
//! can be asked for by its id (see `gage_connector::ending`).

use std::env;
use std::fs::{self, File};
use std::io;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use gage_connector::ending;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, RPC_E_CHANGED_MODE};
use windows::Win32::Security::Authentication::Identity::{GetUserNameExW, NameSamCompatible};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::System::TaskScheduler::{
    IRegisteredTask, ITaskFolder, ITaskService, TASK_CREATE_OR_UPDATE,
    TASK_LOGON_INTERACTIVE_TOKEN, TaskScheduler,
};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{BSTR, HRESULT, PWSTR};
use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Console::{STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};

use super::{State, variables};

/// How long the program has to end once it is asked to.
const ENDING_TIME: Duration = Duration::from_secs(10);

/// A service of this program.
pub struct Unit {
    /// What the task is called, before the name of the user.
    title: &'static str,
    description: &'static str,
    /// What the program is run with.
    arguments: [&'static str; 3],
    /// Where its output goes. The file beside it holds its process id.
    log: fn() -> PathBuf,
}

pub const CONNECTOR: Unit = Unit {
    title: "Gage Connector",
    description: "Copies your coding agent sessions to your Gage hub.",
    arguments: ["connector", "start", "--service"],
    log: crate::cmd_connector::log_path,
};

pub const HUB: Unit = Unit {
    title: "Gage Hub",
    description: "Keeps your coding agent sessions and answers queries of them.",
    arguments: ["hub", "start", "--service"],
    log: crate::cmd_hub::log_path,
};

/// Whether Task Scheduler answers this user.
pub fn is_available() -> bool {
    folder().is_ok()
}

/// Where the service that logs to `log` keeps its process id.
fn pid_file(log: &Path) -> PathBuf {
    log.with_extension("pid")
}

/// The process id that the service that logs to `log` kept, when it kept
/// one.
fn kept_pid(log: &Path) -> anyhow::Result<Option<u32>> {
    match fs::read_to_string(pid_file(log)) {
        Ok(text) => Ok(text.trim().parse().ok()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).context("reading the process id of the service"),
    }
}

/// The ids of the processes that run a program with the name of this one.
fn programs_running() -> anyhow::Result<Vec<u32>> {
    let this = env::current_exe().context("finding this program")?;
    let name = this
        .file_name()
        .context("finding the name of this program")?;
    let name = name.to_string_lossy().to_lowercase();
    // SAFETY: the arguments ask for every process
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error()).context("listing the processes");
    }
    // SAFETY: zeros are valid for this structure, which has only numbers
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = u32::try_from(size_of::<PROCESSENTRY32W>()).unwrap_or(0);
    let mut found = Vec::new();
    // SAFETY: the snapshot is open, and the entry says its own size
    let mut has_entry = unsafe { Process32FirstW(snapshot, &raw mut entry) } != 0;
    while has_entry {
        let length = entry.szExeFile.iter().position(|c| *c == 0);
        let file = entry.szExeFile.get(..length.unwrap_or(0)).unwrap_or(&[]);
        if String::from_utf16_lossy(file).to_lowercase() == name {
            found.push(entry.th32ProcessID);
        }
        // SAFETY: as above
        has_entry = unsafe { Process32NextW(snapshot, &raw mut entry) } != 0;
    }
    // SAFETY: the snapshot is open, and nothing has it after this
    unsafe { CloseHandle(snapshot) };
    Ok(found)
}

/// Have what this process writes from here on go to the end of the file
/// at `path`, and keep the id of this process beside it. A service has no
/// console that keeps what it writes, and no task that says that it runs.
pub fn log_to(path: &Path) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(pid_file(path), std::process::id().to_string())?;
    let file = File::options().append(true).create(true).open(path)?;
    let handle = file.as_raw_handle();
    // SAFETY: the handle is open, and stays so for as long as the process
    // runs, since the file is not closed
    let is_set = unsafe {
        SetStdHandle(STD_OUTPUT_HANDLE, handle.cast()) != 0
            && SetStdHandle(STD_ERROR_HANDLE, handle.cast()) != 0
    };
    if !is_set {
        return Err(io::Error::last_os_error());
    }
    std::mem::forget(file);
    Ok(())
}

impl Unit {
    pub fn state(&self) -> anyhow::Result<State> {
        if self.task()?.is_none() {
            return Ok(State::NotInstalled);
        }
        Ok(match self.process()? {
            Some(_) => State::Running,
            None => State::Stopped,
        })
    }

    /// The id of the process of the service, when it runs.
    fn process(&self) -> anyhow::Result<Option<u32>> {
        if let Some(pid) = kept_pid(&(self.log)())?
            && ending::is_there(pid).context("asking whether the service runs")?
        {
            return Ok(Some(pid));
        }
        self.adopted()
    }

    /// The process of a service that kept no process id, as one that an
    /// earlier version of this program started. It is the one process of
    /// Gage that can be asked to end and that is not the other service.
    /// Its id is kept from here on. With more than one, it is not known
    /// which it is.
    fn adopted(&self) -> anyhow::Result<Option<u32>> {
        let mine = (self.log)();
        let mut others = Vec::new();
        for unit in [&CONNECTOR, &HUB] {
            let log = (unit.log)();
            if log != mine {
                others.extend(kept_pid(&log)?);
            }
        }
        let this = std::process::id();
        let mut found = Vec::new();
        for pid in programs_running()? {
            if pid != this && !others.contains(&pid) && ending::is_there(pid).unwrap_or(false) {
                found.push(pid);
            }
        }
        let [pid] = found.as_slice() else {
            return Ok(None);
        };
        // What cannot be kept is found again the next time.
        drop(fs::write(pid_file(&mine), pid.to_string()));
        Ok(Some(*pid))
    }

    /// Task Scheduler is not asked, so it is not known.
    pub fn program(&self) -> anyhow::Result<Option<PathBuf>> {
        Ok(None)
    }

    /// Install the task for the program at `program`, in place of an
    /// earlier one, to run from each logon on. It is not started. One that
    /// runs is stopped, since it is the program as it was before.
    pub fn install(&self, program: &Path) -> anyhow::Result<()> {
        let program = program
            .to_str()
            .with_context(|| format!("{} is not UTF-8", program.display()))?;
        let host = console_host()?;
        let host = host
            .to_str()
            .with_context(|| format!("{} is not UTF-8", host.display()))?;
        let user = account()?;
        let arguments = command_line(&self.command(program, &variables()));
        let xml = xml(self.description, &user, host, &arguments);
        if self.state()? == State::Running {
            self.stop()?;
        }
        let none = VARIANT::default();
        // SAFETY: the arguments are valid for the length of the call
        unsafe {
            folder()?.RegisterTask(
                &BSTR::from(self.name()?),
                &BSTR::from(xml),
                TASK_CREATE_OR_UPDATE.0,
                &none,
                &none,
                TASK_LOGON_INTERACTIVE_TOKEN,
                &none,
            )
        }
        .context("adding the task")?;
        Ok(())
    }

    /// What the console host is given: to have no window, then this
    /// program, the variables that it sets first, and what it is to do.
    fn command(&self, program: &str, variables: &[(&str, String)]) -> Vec<String> {
        let mut command = vec!["--headless".to_string(), program.to_string()];
        for (name, value) in variables {
            command.extend(["--set".to_string(), format!("{name}={value}")]);
        }
        command.extend(self.arguments.map(str::to_string));
        command
    }

    /// Start the task. One that runs is left to run.
    pub fn start(&self) -> anyhow::Result<()> {
        if self.process()?.is_some() {
            return Ok(());
        }
        let task = self.task()?.context("the task is not there")?;
        // SAFETY: the argument is valid for the length of the call
        unsafe { task.Run(&VARIANT::default()) }.context("starting the task")?;
        Ok(())
    }

    /// Stop the service until the next logon, by asking its process to
    /// end.
    pub fn stop(&self) -> anyhow::Result<()> {
        let Some(pid) = self.process()? else {
            return Ok(());
        };
        ending::ask(pid).context("asking Gage to end")?;
        let until = Instant::now() + ENDING_TIME;
        while self.process()?.is_some() {
            if Instant::now() > until {
                bail!("Gage did not end. End the process {pid} in Task Manager");
            }
            thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }

    /// Stop and remove the task. Returns whether there was one.
    pub fn uninstall(&self) -> anyhow::Result<bool> {
        if self.state()? == State::NotInstalled {
            return Ok(false);
        }
        self.stop()?;
        // SAFETY: the arguments are valid for the length of the call
        unsafe { folder()?.DeleteTask(&BSTR::from(self.name()?), 0) }
            .context("removing the task")?;
        Ok(true)
    }

    /// The task, or `None` when it is not installed.
    fn task(&self) -> anyhow::Result<Option<IRegisteredTask>> {
        // SAFETY: the argument is valid for the length of the call
        match unsafe { folder()?.GetTask(&BSTR::from(self.name()?)) } {
            Ok(task) => Ok(Some(task)),
            Err(e) if e.code() == HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0) => Ok(None),
            Err(e) => Err(e).context("looking for the task"),
        }
    }

    /// The name of the task. The users of a computer have their tasks in
    /// one place, so it names the user too.
    fn name(&self) -> anyhow::Result<String> {
        let account = account()?;
        Ok(format!("{} ({})", self.title, account.replace('\\', " ")))
    }
}

/// The console host of Windows, which runs a program of the console
/// without a window when it is told to.
pub fn console_host() -> anyhow::Result<PathBuf> {
    let root = env::var_os("SystemRoot").context("SystemRoot is not set")?;
    let host = PathBuf::from(root).join("System32").join("conhost.exe");
    if !host.is_file() {
        bail!("{} is missing", host.display());
    }
    Ok(host)
}

/// The user as Windows names them, such as `BOX\ada`.
fn account() -> anyhow::Result<String> {
    let mut name = [0; 512];
    let mut size = u32::try_from(name.len()).unwrap_or(u32::MAX);
    // SAFETY: the size is that of the buffer
    let is_known = unsafe {
        GetUserNameExW(
            NameSamCompatible,
            Some(PWSTR(name.as_mut_ptr())),
            &raw mut size,
        )
    };
    if !is_known {
        return Err(io::Error::last_os_error()).context("asking for the user's name");
    }
    let name = name.get(..size as usize).context("the name is too long")?;
    String::from_utf16(name).context("reading the user's name")
}

/// `arguments` as one line, which programs split again by the rules of the
/// C runtime.
pub fn command_line(arguments: &[String]) -> String {
    let quoted: Vec<_> = arguments.iter().map(|a| quote(a)).collect();
    quoted.join(" ")
}

/// A backslash stands for itself unless a quotation mark follows.
pub fn quote(argument: &str) -> String {
    if !argument.is_empty() && !argument.contains([' ', '\t', '\n', '"']) {
        return argument.to_string();
    }
    let mut quoted = String::from("\"");
    let mut backslashes = 0;
    for c in argument.chars() {
        if c == '"' {
            quoted.push_str(&"\\".repeat(backslashes + 1));
        }
        backslashes = if c == '\\' { backslashes + 1 } else { 0 };
        quoted.push(c);
    }
    quoted.push_str(&"\\".repeat(backslashes));
    quoted.push('"');
    quoted
}

/// The folder of tasks that every user can add to.
fn folder() -> anyhow::Result<ITaskFolder> {
    let none = VARIANT::default();
    // SAFETY: the arguments are valid for the length of each call. This
    // thread keeps COM until it ends.
    unsafe {
        let initialized = CoInitializeEx(None, COINIT_MULTITHREADED);
        if initialized != RPC_E_CHANGED_MODE {
            initialized.ok().context("starting COM")?;
        }
        let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)
            .context("finding Task Scheduler")?;
        service
            .Connect(&none, &none, &none, &none)
            .context("connecting to Task Scheduler")?;
        service
            .GetFolder(&BSTR::from("\\"))
            .context("opening Task Scheduler")
    }
}

/// The definition of the task. With no limit to its time Windows would end
/// it after three days.
fn xml(description: &str, user: &str, program: &str, arguments: &str) -> String {
    let [description, user, program, arguments] =
        [description, user, program, arguments].map(escape);
    format!(
        r#"<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>{description}</Description>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <UserId>{user}</UserId>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <RestartOnFailure>
      <Interval>PT1M</Interval>
      <Count>10</Count>
    </RestartOnFailure>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{program}</Command>
      <Arguments>{arguments}</Arguments>
    </Exec>
  </Actions>
</Task>
"#
    )
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_definition_is_escaped() {
        let host = r"C:\Windows\System32\conhost.exe";
        let xml = xml("x", r"BOX\a&b", host, r"--headless C:\a&b\gage.exe");
        assert!(xml.contains(r"<Arguments>--headless C:\a&amp;b\gage.exe</Arguments>"));
        assert_eq!(xml.matches(r"<UserId>BOX\a&amp;b</UserId>").count(), 2);
    }

    #[test]
    fn the_console_host_runs_this_program_with_no_window() {
        let variables = [("GAGE_HOME", r"C:\my gage".to_string())];
        let command = HUB.command(r"C:\Users\ada\.local\bin\gage.exe", &variables);
        assert_eq!(
            command_line(&command),
            r#"--headless C:\Users\ada\.local\bin\gage.exe --set "GAGE_HOME=C:\my gage" hub start --service"#
        );
        let command = CONNECTOR.command(r"C:\gage.exe", &[]);
        assert_eq!(
            command_line(&command),
            r"--headless C:\gage.exe connector start --service"
        );
    }

    #[test]
    fn arguments_are_split_as_they_were() {
        assert_eq!(quote(r"C:\a\b"), r"C:\a\b");
        assert_eq!(quote(""), r#""""#);
        assert_eq!(quote(r"C:\a b\"), r#""C:\a b\\""#);
        assert_eq!(quote(r#"a\"b"#), r#""a\\\"b""#);
    }

    #[test]
    fn a_service_keeps_its_process_id_beside_its_log() {
        let log = Path::new(r"C:\Users\ada\.gage\hub\run\hub.log");
        assert_eq!(
            pid_file(log),
            Path::new(r"C:\Users\ada\.gage\hub\run\hub.pid")
        );
    }

    #[test]
    fn task_scheduler_answers_and_the_user_has_an_account() {
        // This test is one of the processes that run this program.
        assert!(programs_running().unwrap().contains(&std::process::id()));
        assert!(is_available());
        HUB.state().unwrap();
        let account = account().unwrap();
        assert_eq!(account.split('\\').count(), 2, "{account}");
    }
}
