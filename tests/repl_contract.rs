//! Exercise the real REPL process with no network or account access.
use std::{
  io::Write,
  process::{Command, Stdio},
};

fn repl(input: &str) -> std::process::Output {
  repl_env(input, &[])
}

fn repl_env(input: &str, env: &[(&str, &str)]) -> std::process::Output {
  let d = tempfile::tempdir().unwrap();
  let mut child = Command::new(env!("CARGO_BIN_EXE_xjtulms"))
    .arg("--session-file")
    .arg(d.path().join("nonexistent.json"))
    .arg("repl")
    .env("TERM", "xterm-256color")
    .env_remove("NO_COLOR")
    .env_remove("CLICOLOR_FORCE")
    .envs(env.iter().copied())
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .unwrap();
  child
    .stdin
    .take()
    .unwrap()
    .write_all(input.as_bytes())
    .unwrap();
  child.wait_with_output().unwrap()
}

#[test]
fn short_help_and_eof_work_without_a_session() {
  let out = repl("h\nhw --help\n");
  assert!(out.status.success());
  assert!(out.stdout.is_empty());
  let help = String::from_utf8_lossy(&out.stderr);
  assert!(help.contains("send"));
  assert!(help.contains("[TARGET]"));
}

#[test]
fn errors_do_not_prevent_later_commands_and_quit_stops_input() {
  let out = repl("bad-command\nme\nh hw\nq\nNEVER_EXECUTED\n");
  assert!(!out.status.success());
  let errors = String::from_utf8_lossy(&out.stderr);
  assert!(errors.contains("bad-command"));
  assert!(errors.contains("未登录"));
  assert!(errors.contains("[TARGET]"));
  assert!(!errors.contains("NEVER_EXECUTED"));
  assert!(out.stdout.is_empty());
}

#[test]
fn an_operation_code_without_a_list_is_rejected_before_any_request() {
  let out = repl("hw h0\nq\n");
  let errors = String::from_utf8_lossy(&out.stderr);
  // A failed command still fails a piped REPL at the end.
  assert!(!out.status.success());
  assert!(errors.contains("操作码 h0 没有对应的作业 ID"));
  assert!(
    !errors.contains("未登录"),
    "no request is made for a bad code"
  );
  assert!(out.stdout.is_empty());
}

#[test]
fn stdin_password_login_cannot_swallow_following_repl_commands() {
  let out = repl("login --username example --password-stdin\nh\nq\n");
  let errors = String::from_utf8_lossy(&out.stderr);
  assert!(!out.status.success());
  assert!(errors.contains("已拒绝"));
  assert!(errors.contains("短命令"));
}

#[test]
fn highlighting_is_off_in_a_pipe_unless_color_is_forced() {
  let plain = repl("h\nbad-command\n");
  let text = String::from_utf8_lossy(&plain.stderr);
  assert!(!text.contains('\x1b'), "a pipe must stay plain for scripts");

  let forced = repl_env("h\nh send\nbad-command\n", &[("CLICOLOR_FORCE", "1")]);
  let text = String::from_utf8_lossy(&forced.stderr);
  assert!(text.contains("\x1b[1;36mhw\x1b[0m"));
  assert!(text.contains("--dry-run\x1b[0m"));
  assert!(text.contains("\x1b[1;31m错误\x1b[0m："));
  // Same words as before, and the failed command is still reported.
  assert!(text.contains("bad-command"));
  assert!(!forced.status.success());

  let muted = repl_env(
    "h\nbad-command\n",
    &[("CLICOLOR_FORCE", "1"), ("NO_COLOR", "1")],
  );
  assert!(
    !String::from_utf8_lossy(&muted.stderr).contains('\x1b'),
    "NO_COLOR wins over forced color"
  );
}

#[test]
fn shell_shortcuts_share_the_canonical_help() {
  let bin = env!("CARGO_BIN_EXE_xjtulms");
  for args in [
    vec!["--json", "--session-file", "hw", "send", "--help"],
    vec!["help", "send"],
    vec!["assignments", "submit", "--help"],
  ] {
    let out = Command::new(bin).args(args).output().unwrap();
    assert!(out.status.success());
    assert!(out.stderr.is_empty());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("assignments submit") && text.contains("--dry-run"));
  }
}

#[test]
fn narrow_detailed_help_fits_with_and_without_color() {
  use unicode_width::UnicodeWidthStr;
  for color in ["0", "1"] {
    let out = repl_env(
      "h send\nq\n",
      &[("COLUMNS", "34"), ("CLICOLOR_FORCE", color)],
    );
    assert!(out.status.success() && out.stdout.is_empty());
    let text = String::from_utf8(out.stderr).unwrap();
    let plain = console::strip_ansi_codes(&text);
    assert!(plain.contains("--comment-file") && plain.contains("正式提交"));
    assert_eq!(text.contains('\x1b'), color == "1");
    assert!(plain.lines().all(|line| line.width() < 34), "{plain}");
  }
}

#[test]
fn quiz_help_and_typed_quiz_codes_work_in_repl() {
  let out = repl("h quiz\nh quizzes show\nquizzes show 7 t0\nq\n");
  let text = String::from_utf8_lossy(&out.stderr);
  assert!(text.contains("[COURSE_ID]"));
  assert!(text.contains("<QUIZ_ID>"));
  assert!(text.contains("操作码 t0 没有对应的测验 ID"));
  assert!(!text.contains("未登录"));
}
