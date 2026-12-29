//! The services as tasks of Task Scheduler that start when the user logs
//! on. A user can add them for their own logon without an administrator.
//!
//! This program is one of the console, and a task that ran it would open
//! a window at each logon. So a task runs the console host of Windows
//! without a window, and that runs this program.

use std::env;
use std::fs::{self, File};
use std::io;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, RPC_E_CHANGED_MODE};
use windows::Win32::Security::Authentication::Identity::{GetUserNameExW, NameSamCompatible};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::System::TaskScheduler::{
    IRegisteredTask, ITaskFolder, ITaskService, TASK_CREATE_OR_UPDATE,
    TASK_LOGON_INTERACTIVE_TOKEN, TASK_STATE_QUEUED, TASK_STATE_RUNNING, TaskScheduler,
};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{BSTR, HRESULT, PWSTR};
use windows_sys::Win32::System::Console::{STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle};

use super::{State, variables};

/// How long the program has to end once its task is stopped.
const ENDING_TIME: Duration = Duration::from_secs(10);

/// How long a program that cannot start has to end. Windows ends one whose
/// DLL is missing at once.
const STARTING_TIME: Duration = Duration::from_secs(2);

/// What Windows ends a program with when a DLL that it needs is missing.
const DLL_NOT_FOUND: u32 = 0xC000_0135;

/// A service of this program.
pub struct Unit {
    /// What the task is called, before the name of the user.
    title: &'static str,
    description: &'static str,
    /// What the program is run with.
    arguments: [&'static str; 3],
}

pub const CONNECTOR: Unit = Unit {
    title: "Gage Connector",
    description: "Copies your coding agent sessions to your Gage hub.",
    arguments: ["connector", "start", "--service"],
};

pub const HUB: Unit = Unit {
    title: "Gage Hub",
    description: "Keeps your coding agent sessions and answers queries of them.",
    arguments: ["hub", "start", "--service"],
};

/// Whether Task Scheduler answers this user.
pub fn is_available() -> bool {
    folder().is_ok()
}

/// Have what this process writes from here on go to the end of the file
/// at `path`. A service has no console that keeps it.
pub fn log_to(path: &Path) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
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
        let Some(task) = self.task()? else {
            return Ok(State::NotInstalled);
        };
        Ok(if is_running(&task)? {
            State::Running
        } else {
            State::Stopped
        })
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

    /// Start the task, and fail when its program ends by a failure right
    /// away.
    pub fn start(&self) -> anyhow::Result<()> {
        let task = self.task()?.context("the task is not there")?;
        // The result of the task is that of an earlier run until this one
        // ends.
        let before = last_run(&task);
        // SAFETY: the argument is valid for the length of the call
        unsafe { task.Run(&VARIANT::default()) }.context("starting the task")?;
        let until = Instant::now() + STARTING_TIME;
        while Instant::now() < until {
            if !is_running(&task)?
                && last_run(&task) != before
                && let Some(reason) = failure_of(&task)?
            {
                bail!("Gage did not start in the background: {reason}");
            }
            thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }

    /// Stop the task until the next logon. The program is told that its
    /// console closes, and ends as it does when a terminal is closed.
    pub fn stop(&self) -> anyhow::Result<()> {
        let Some(task) = self.task()? else {
            return Ok(());
        };
        // SAFETY: the argument has to be zero
        unsafe { task.Stop(0) }.context("stopping the task")?;
        if !has_ended(&task)? {
            bail!("the task did not end");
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
fn console_host() -> anyhow::Result<PathBuf> {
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
fn command_line(arguments: &[String]) -> String {
    let quoted: Vec<_> = arguments.iter().map(|a| quote(a)).collect();
    quoted.join(" ")
}

/// A backslash stands for itself unless a quotation mark follows.
fn quote(argument: &str) -> String {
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

fn failure_of(task: &IRegisteredTask) -> anyhow::Result<Option<String>> {
    // SAFETY: the call has no requirements
    let result = unsafe { task.LastTaskResult() }.context("asking how the task ended")?;
    Ok(failure_text(result.cast_unsigned()))
}

/// What to say of the result of a task, or `None` when it is no failure.
/// The result is what the program ended with, or a status of Task
/// Scheduler, as that the task has not run or that the user ended it.
fn failure_text(result: u32) -> Option<String> {
    match result {
        0 | 0x0004_1300..=0x0004_13FF => None,
        DLL_NOT_FOUND => Some(format!(
            "Windows did not find a file that the program needs ({result:#X})"
        )),
        _ => Some(format!("the program ended with {result:#X}")),
    }
}

/// When the task ran last, as Task Scheduler tells it, or `None` when it
/// cannot tell.
fn last_run(task: &IRegisteredTask) -> Option<f64> {
    // SAFETY: the call has no requirements
    unsafe { task.LastRunTime() }.ok()
}

/// Wait for the task to end. Returns whether it did.
fn has_ended(task: &IRegisteredTask) -> anyhow::Result<bool> {
    let until = Instant::now() + ENDING_TIME;
    while is_running(task)? {
        if Instant::now() > until {
            return Ok(false);
        }
        thread::sleep(Duration::from_millis(100));
    }
    Ok(true)
}

fn is_running(task: &IRegisteredTask) -> anyhow::Result<bool> {
    // SAFETY: the call has no requirements
    let state = unsafe { task.State() }.context("asking for the state of the task")?;
    Ok(state == TASK_STATE_RUNNING || state == TASK_STATE_QUEUED)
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
    fn a_result_is_a_failure_when_the_program_failed() {
        // Ended well, has not run, and ended by the user
        for result in [0, 0x0004_1303, 0x0004_1306] {
            assert_eq!(failure_text(result), None, "{result:#X}");
        }
        let missing = failure_text(DLL_NOT_FOUND).unwrap();
        assert!(missing.contains("0xC0000135"), "{missing}");
        assert_eq!(
            failure_text(1).as_deref(),
            Some("the program ended with 0x1")
        );
    }

    #[test]
    fn task_scheduler_answers_and_the_user_has_an_account() {
        assert!(is_available());
        HUB.state().unwrap();
        let account = account().unwrap();
        assert_eq!(account.split('\\').count(), 2, "{account}");
    }
}
