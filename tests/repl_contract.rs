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
  assert!(help.contains("[COURSE_ID]"));
}

#[test]
fn errors_do_not_prevent_later_commands_and_quit_stops_input() {
  let out = repl("bad-command\nme\nh hw\nq\nNEVER_EXECUTED\n");
  assert!(!out.status.success());
  let errors = String::from_utf8_lossy(&out.stderr);
  assert!(errors.contains("bad-command"));
  assert!(errors.contains("未登录"));
  assert!(errors.contains("[COURSE_ID]"));
  assert!(!errors.contains("NEVER_EXECUTED"));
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

  let forced = repl_env("h\nbad-command\n", &[("CLICOLOR_FORCE", "1")]);
  let text = String::from_utf8_lossy(&forced.stderr);
  assert!(text.contains("\x1b[1mhw [课程ID | --all] [--include-submitted]\x1b[0m\n"));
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
