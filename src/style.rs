//! Highlighting for terminal output.
//!
//! By default, pipes and redirections stay plain, so scripts and copy-paste keep
//! working. `NO_COLOR` and `TERM=dumb` turn color off; `CLICOLOR_FORCE=1` keeps the interactive
//! look in a pipe (for `less -R` and tests).
use std::io::IsTerminal;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Style {
  enabled: bool,
}

/// `CLICOLOR_FORCE` asks for the interactive look even when the output is not a terminal.
fn forced() -> bool {
  std::env::var_os("CLICOLOR_FORCE").is_some_and(|value| value != "0")
}

/// Whether stdout uses the aligned layout: a terminal, or forced color.
pub fn aligned() -> bool {
  std::io::stdout().is_terminal() || forced()
}

impl Style {
  /// Never writes escape sequences.
  pub const PLAIN: Self = Self { enabled: false };

  /// Always highlights, whatever the terminal: for tests and forced color.
  pub const COLOR: Self = Self { enabled: true };

  /// Highlight for the interactive REPL: on a terminal or with `CLICOLOR_FORCE`, unless
  /// `NO_COLOR` is set or the terminal is dumb.
  pub fn interactive() -> Self {
    Self::for_terminal(std::io::stdout().is_terminal())
  }

  pub fn stderr() -> Self {
    Self::for_terminal(std::io::stderr().is_terminal())
  }

  fn for_terminal(is_terminal: bool) -> Self {
    let dumb = std::env::var_os("TERM").is_some_and(|term| term == "dumb");
    let no_color = std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty());
    Self {
      enabled: !no_color && !dumb && (forced() || is_terminal),
    }
  }

  pub fn enabled(&self) -> bool {
    self.enabled
  }

  fn wrap(self, codes: &str, text: &str) -> String {
    if !self.enabled || text.is_empty() {
      text.to_owned()
    } else {
      format!("\x1b[{codes}m{text}\x1b[0m")
    }
  }

  pub fn bold(self, text: &str) -> String {
    self.wrap("1", text)
  }

  pub fn dim(self, text: &str) -> String {
    self.wrap("2", text)
  }

  pub fn green(self, text: &str) -> String {
    self.wrap("32", text)
  }

  pub fn bold_red(self, text: &str) -> String {
    self.wrap("1;31", text)
  }

  pub fn bold_yellow(self, text: &str) -> String {
    self.wrap("1;33", text)
  }

  pub fn bold_cyan(self, text: &str) -> String {
    self.wrap("1;36", text)
  }

  pub fn bold_blue(self, text: &str) -> String {
    self.wrap("1;34", text)
  }

  pub fn bold_magenta(self, text: &str) -> String {
    self.wrap("1;35", text)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn plain_style_never_writes_escapes() {
    assert_eq!(Style::PLAIN.bold("作业"), "作业");
    assert_eq!(Style::PLAIN.bold_red(""), "");
    assert!(!Style::PLAIN.enabled());
  }

  #[test]
  fn enabled_style_wraps_the_whole_text_and_resets() {
    let style = Style::COLOR;
    assert_eq!(style.bold("作业"), "\x1b[1m作业\x1b[0m");
    assert_eq!(
      style.bold_yellow("即将正式提交"),
      "\x1b[1;33m即将正式提交\x1b[0m"
    );
    assert_eq!(style.dim(""), "");
    assert!(style.enabled());
  }

  #[test]
  fn column_colors_are_bright_variants() {
    let style = Style::COLOR;
    assert_eq!(style.bold_blue("课"), "\x1b[1;34m课\x1b[0m");
    assert_eq!(style.bold_magenta("课"), "\x1b[1;35m课\x1b[0m");
    assert_eq!(Style::PLAIN.bold_blue("课"), "课");
  }
}
