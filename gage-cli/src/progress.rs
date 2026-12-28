//! The progress indicator: one row on standard error that shows what a
//! command is doing while it does it.
//!
//! The row is a spinner and a label. Once work that has steps has run for
//! [`BAR_DELAY`], the row gains a short bar and a count, so work that ends
//! quickly never flashes a bar. The row goes when the work ends.

use std::time::{Duration, Instant};

use cliclack as cli;

use crate::style::INDICATOR_TEMPLATE;

/// How long work runs before the row shows its bar.
const BAR_DELAY: Duration = Duration::from_millis(200);

/// The row, for as long as the value lives.
pub struct Indicator {
    bar: cli::ProgressBar,
    label: String,
    started: Instant,
    is_bar: bool,
}

impl Indicator {
    /// A started spinner showing `label`. The row is started at once so
    /// that every later change draws with the theme's style.
    pub fn start(label: &str) -> Self {
        let bar = cli::spinner();
        bar.start(label);
        Self {
            bar,
            label: label.to_string(),
            started: Instant::now(),
            is_bar: false,
        }
    }

    /// Say that `done` of `total` steps are complete.
    pub fn set(&mut self, done: usize, total: usize) {
        if !shows_bar(self.started.elapsed(), total) {
            return;
        }
        // The count is set before the template is applied, since applying
        // it draws a frame.
        self.bar.set_length(total as u64);
        self.bar.set_position(done as u64);
        if !self.is_bar {
            self.bar = self.bar.clone().with_template(INDICATOR_TEMPLATE);
            self.is_bar = true;
            // `start` is how cliclack applies a template
            self.bar.start(&self.label);
        }
    }
}

impl Drop for Indicator {
    fn drop(&mut self) {
        self.bar.clear();
    }
}

/// Whether work of `total` steps that has run for `elapsed` shows a bar.
fn shows_bar(elapsed: Duration, total: usize) -> bool {
    total > 0 && elapsed >= BAR_DELAY
}

/// Show the row with `label` while `f` runs.
pub fn busy<T>(label: &str, f: impl FnOnce() -> T) -> T {
    let _indicator = Indicator::start(label);
    f()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bar_shows_only_for_work_with_steps_that_runs_past_the_delay() {
        assert!(!shows_bar(Duration::ZERO, 4));
        assert!(shows_bar(BAR_DELAY, 4));
        assert!(!shows_bar(BAR_DELAY, 0));
    }
}
