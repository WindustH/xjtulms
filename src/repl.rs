//! Small interactive frontend: aliases become ordinary CLI commands.
//! No shell execution, no implicit submission, no on-disk command history.
use crate::{AssignmentCommand, Cli, Command, MaterialCommand, RecordingCommand, run_with_cancel};
use anyhow::{Context, Result, bail, ensure};
use clap::Parser;
use rustyline::{
  Editor, completion::Completer, error::ReadlineError, highlight::Highlighter, hint::Hinter,
  history::DefaultHistory, validate::Validator,
};
use std::{
  borrow::Cow,
  io::{self, IsTerminal},
};
use unicode_width::UnicodeWidthStr;
use xjtulms::{
  codes,
  style::{self, Style},
};

const HELP: &str = r#"短命令（尖括号内容请替换为真实 ID）：
  c [--search 关键词] [--all]     本学期进行中的课程；--all 包含历史课程
  hw [课程ID | --all] [--include-submitted]
                                 只看未完成（未提交）的作业；--include-submitted 含已提交；
                                 --all 含历史课程
  show <作业ID>                  题目、提交、评分和评语
  his <作业ID>                   提交历史
  send <作业ID> -f <文件>         提交作业；仍需二次确认
       [--comment 说明] [--dry-run]  可先预览，不上传、不提交
  up <文件>                      只上传文件，不提交作业
  m <课程ID>                     课件列表
  md <课程ID> --id <文件ID>       下载课件；--all 下载整门课
  v <课程ID>                     录像列表
  vs <录像ID>                    查看可用机位
  vd <录像ID> [--track all]       下载录像；默认电脑/PPT 画面
    列表最左一列是操作码（0、1、2…），可代替对应的 ID，每次查询后重新编号：
    hw/m/v 的课程、show/his/send 的作业、md --id 的课件、vs/vd 的录像各用各的编号
  me                             登录状态
  login [-u 学号] / logout       登录 / 删除本机会话
  h / help / ?                   查看本帮助；h hw 查看某条命令选项
  q / quit / exit                退出（也可 Ctrl-D）

可以使用 ↑/↓ 翻阅本次会话的历史命令；不会保存到磁盘。
路径或说明含空格时加引号，例如：send 123 -f "实验 报告.pdf" --dry-run
支持 --json 和原有完整命令；这里不是系统 shell，不展开 ~、$变量、管道或重定向。"#;

#[derive(Debug)]
struct Alias {
  short: &'static str,
  command: &'static [&'static str],
}

const ALIASES: &[Alias] = &[
  Alias {
    short: "c",
    command: &["courses"],
  },
  Alias {
    short: "hw",
    command: &["assignments", "list"],
  },
  Alias {
    short: "show",
    command: &["assignments", "show"],
  },
  Alias {
    short: "his",
    command: &["assignments", "history"],
  },
  Alias {
    short: "send",
    command: &["assignments", "submit"],
  },
  Alias {
    short: "up",
    command: &["upload"],
  },
  Alias {
    short: "m",
    command: &["materials", "list"],
  },
  Alias {
    short: "md",
    command: &["materials", "download"],
  },
  Alias {
    short: "v",
    command: &["recordings", "list"],
  },
  Alias {
    short: "vs",
    command: &["recordings", "sources"],
  },
  Alias {
    short: "vd",
    command: &["recordings", "download"],
  },
  Alias {
    short: "me",
    command: &["status"],
  },
];

/// Replaces the operation codes of a command by the IDs of the lists the last queries showed.
/// Returns (kind, code, ID) for every number that stood for something else.
fn resolve_codes(cli: &mut Cli, codes: &codes::Shared) -> Result<Vec<(codes::Kind, u64, u64)>> {
  let locked = codes::lock(codes);
  let lists = &*locked;
  let mut used = Vec::new();
  let mut swap = |kind, argument: &mut u64| -> Result<()> {
    let id = lists.resolve(kind, *argument).map_err(anyhow::Error::msg)?;
    if id != *argument {
      used.push((kind, *argument, id));
      *argument = id;
    }
    Ok(())
  };
  match &mut cli.command {
    Command::Assignments { command } => match command {
      AssignmentCommand::List {
        course_id: Some(course_id),
        ..
      } => swap(codes::Kind::Course, course_id)?,
      AssignmentCommand::Show { activity_id }
      | AssignmentCommand::History { activity_id }
      | AssignmentCommand::Submit { activity_id, .. } => swap(codes::Kind::Homework, activity_id)?,
      _ => {}
    },
    Command::Materials { command } => match command {
      MaterialCommand::List { course_id } => swap(codes::Kind::Course, course_id)?,
      // `--all` downloads every file, so there is no file code to replace.
      MaterialCommand::Download { course_id, id, .. } => {
        swap(codes::Kind::Course, course_id)?;
        if let Some(id) = id {
          swap(codes::Kind::Material, id)?;
        }
      }
    },
    Command::Recordings { command } => match command {
      RecordingCommand::List { course_id } => swap(codes::Kind::Course, course_id)?,
      RecordingCommand::Sources { lesson_id } | RecordingCommand::Download { lesson_id, .. } => {
        swap(codes::Kind::Recording, lesson_id)?
      }
    },
    _ => {}
  }
  Ok(used)
}

enum Input {
  Empty,
  Help,
  Exit,
  Message(String),
  Command(Box<Cli>),
}

fn parse_line(line: &str, parent: &Cli) -> Result<Input> {
  let mut words =
    shell_words::split(line).context("引号未闭合，请把带空格的路径/说明放在成对引号中")?;
  if words.first().is_some_and(|s| s == "xjtulms") {
    words.remove(0);
  }
  let Some(first) = words.first() else {
    return Ok(Input::Empty);
  };
  if matches!(first.as_str(), "q" | "quit" | "exit" | ":q") {
    ensure!(words.len() == 1, "退出命令不接受参数");
    return Ok(Input::Exit);
  }
  if matches!(first.as_str(), "h" | "help" | "?") {
    if words.len() == 1 {
      return Ok(Input::Help);
    }
    words.remove(0);
    words.push("--help".into());
  }
  // Allow both `hw --json` and `--json hw`, including a per-command session file.
  let mut i = 0;
  while let Some(word) = words.get(i) {
    match word.as_str() {
      "--json" => i += 1,
      "--session-file" => i += 2,
      _ if word.starts_with("--session-file=") => i += 1,
      _ => break,
    }
  }
  if let Some(alias) = words
    .get(i)
    .and_then(|s| ALIASES.iter().find(|a| a.short == s))
  {
    words.splice(i..=i, alias.command.iter().map(|s| s.to_string()));
  }
  let explicit_session = words
    .iter()
    .any(|s| s == "--session-file" || s.starts_with("--session-file="));
  let mut cli = match Cli::try_parse_from(std::iter::once("xjtulms".to_owned()).chain(words)) {
    Ok(cli) => cli,
    Err(error) if !error.use_stderr() => return Ok(Input::Message(error.to_string())),
    Err(error) => return Err(error.into()),
  };
  ensure!(
    !matches!(cli.command, Command::Repl),
    "已经在 REPL 中；输入 h 查看帮助，q 退出"
  );
  ensure!(
    !matches!(
      cli.command,
      Command::Login {
        password_stdin: true,
        ..
      }
    ),
    "REPL 中请用 login 隐藏输入密码，或导入 Cookie；--password-stdin 会吞掉后续命令，已拒绝"
  );
  if !explicit_session {
    cli.session_file = parent.session_file.clone();
  }
  cli.json |= parent.json;
  cli.pretty |= parent.pretty;
  cli.width = parent.width;
  cli.codes = parent.codes.clone();
  Ok(Input::Command(Box::new(cli)))
}

/// Terminal columns for the tables: the live terminal size, else a usable `COLUMNS` value
/// (piped output with forced alignment, or a test), else unlimited.
fn columns_from(value: Option<&std::ffi::OsStr>, terminal: Option<usize>) -> Option<usize> {
  terminal.or_else(|| {
    value
      .and_then(|v| v.to_str())
      .and_then(|s| s.parse::<usize>().ok())
      .filter(|columns| *columns >= 10)
  })
}

fn terminal_columns(editor: Option<&mut Editor<PromptStyle, DefaultHistory>>) -> Option<usize> {
  // `dimensions` asks the terminal itself; the editor used for input is reused when there is one.
  let live = match editor {
    Some(editor) => editor
      .dimensions()
      .map(|(columns, _rows)| usize::from(columns)),
    None => Editor::<PromptStyle, DefaultHistory>::new()
      .ok()
      .and_then(|mut probe| {
        probe
          .dimensions()
          .map(|(columns, _rows)| usize::from(columns))
      }),
  };
  columns_from(std::env::var_os("COLUMNS").as_deref(), live)
}

/// Colors the prompt only. rustyline measures the plain prompt, so line editing stays aligned.
struct PromptStyle(Style);

impl Highlighter for PromptStyle {
  fn highlight_prompt<'b, 's: 'b, 'p: 'b>(
    &'s self,
    prompt: &'p str,
    _default: bool,
  ) -> Cow<'b, str> {
    let (name, rest) = prompt.split_once('>').unwrap_or((prompt, ""));
    Cow::Owned(format!(
      "{}{}",
      self.0.bold_cyan(name),
      self.0.dim(&format!(">{rest}"))
    ))
  }
}

impl rustyline::Helper for PromptStyle {}
impl Completer for PromptStyle {
  type Candidate = String;
}
impl Hinter for PromptStyle {
  type Hint = String;
}
impl Validator for PromptStyle {}

/// The start-up banner: the title and the key list share a line when the terminal is wide
/// enough, otherwise the keys are packed onto as few lines as fit (never wrapped by the terminal).
fn banner(style: Style, width: Option<usize>) -> String {
  const KEYS: [(&str, &str, &str); 4] = [
    ("c", " 查课程", "c 查课程"),
    ("hw", " 查未完成作业", "hw 查未完成作业"),
    ("h", " 帮助", "h 帮助"),
    ("q", " 退出", "q 退出"),
  ];
  let title = "xjtulms REPL";
  let colored = |key: &str, rest: &str| format!("{}{}", style.bold(key), rest);
  let room = width.map_or(usize::MAX, |columns| columns.saturating_sub(1).max(1));
  let all = KEYS
    .iter()
    .map(|(_, _, plain)| *plain)
    .collect::<Vec<_>>()
    .join(" · ");
  if title.width() + 3 + all.width() <= room {
    let keys = KEYS
      .iter()
      .map(|(key, rest, _)| colored(key, rest))
      .collect::<Vec<_>>()
      .join(" · ");
    return format!("{} · {keys}", style.bold(title));
  }
  let mut lines: Vec<String> = Vec::new();
  let mut used = 0;
  for &(key, rest, plain) in &KEYS {
    let wide = plain.width();
    match lines.last_mut() {
      Some(line) if used + 3 + wide <= room => {
        line.push_str(" · ");
        line.push_str(&colored(key, rest));
        used += 3 + wide;
      }
      _ => {
        lines.push(colored(key, rest));
        used = wide;
      }
    }
  }
  std::iter::once(style.bold(title))
    .chain(lines)
    .collect::<Vec<_>>()
    .join("\n")
}

/// Bold the command part of each help line; descriptions stay plain.
fn highlight_help(help: &str, style: Style) -> String {
  help
    .lines()
    .map(|line| {
      // Command lines start with two spaces; a longer indent continues the line above.
      let Some(spec) = line.strip_prefix("  ").filter(|s| !s.starts_with(' ')) else {
        return line.to_owned();
      };
      let end = spec.find("  ").unwrap_or(spec.len());
      format!("  {}{}", style.bold(&spec[..end]), &spec[end..])
    })
    .collect::<Vec<_>>()
    .join("\n")
}

pub async fn run(mut parent: Cli) -> Result<()> {
  let interactive = io::stdin().is_terminal();
  // Aligned and highlighted output is for a terminal (or CLICOLOR_FORCE); a pipe stays plain.
  parent.pretty = style::aligned();
  let style = Style::interactive();
  // Without the file-history feature, rustyline uses only MemHistory.
  let mut editor = if interactive {
    let config = rustyline::Config::builder()
      .behavior(rustyline::Behavior::PreferTerm)
      .max_history_size(100)?
      .history_ignore_space(true)
      .build();
    let mut editor = Editor::<PromptStyle, DefaultHistory>::with_config(config)?;
    editor.set_helper(Some(PromptStyle(style)));
    Some(editor)
  } else {
    None
  };
  if interactive {
    eprintln!("{}", banner(style, terminal_columns(editor.as_mut())));
  }
  // The operation codes of the lists this session has shown; each kind is explained once.
  let codes: codes::Shared = Default::default();
  parent.codes = codes.clone();
  let mut explained = std::collections::HashSet::new();
  let mut had_errors = false;
  loop {
    let line = if let Some(editor) = editor.as_mut() {
      match editor.readline("lms> ") {
        Ok(line) => line,
        Err(ReadlineError::Interrupted) => continue,
        Err(ReadlineError::Eof) => break,
        Err(error) => return Err(error.into()),
      }
    } else {
      let mut line = String::new();
      if io::stdin().read_line(&mut line)? == 0 {
        break;
      }
      line
    };
    // Ask for the size before every command, so resizing the terminal takes effect at once.
    parent.width = terminal_columns(editor.as_mut());
    match parse_line(&line, &parent) {
      Ok(Input::Empty) => {}
      Ok(Input::Help) => eprintln!("{}", highlight_help(HELP, style)),
      Ok(Input::Exit) => break,
      Ok(Input::Message(message)) => eprint!("{message}"),
      Ok(Input::Command(mut cli)) => {
        let substituted = match resolve_codes(&mut cli, &codes) {
          Ok(substituted) => substituted,
          Err(error) => {
            eprintln!("{}：{error:#}", style.bold_red("错误"));
            had_errors = true;
            continue;
          }
        };
        if !matches!(cli.command, Command::Login { .. }) {
          if let Some(editor) = editor.as_mut() {
            editor.add_history_entry(line.as_str())?;
          }
        }
        for (kind, code, id) in substituted {
          let note = format!("操作码 {code} → {} {id}", kind.label());
          eprintln!("{}", style.dim(&note));
        }
        if let Err(error) = run_with_cancel(*cli).await {
          eprintln!("{}：{error:#}", style.bold_red("错误"));
          had_errors = true;
        }
        for kind in codes::lock(&codes).take_fresh() {
          if explained.insert(kind) {
            // Three parts: one line when the terminal is wide enough, else one part per line.
            let hint = kind.hint();
            let parts: Vec<&str> = hint.split('；').collect();
            let lines = xjtulms::table::sentence(&parts, parent.width)
              .iter()
              .map(|line| style.dim(line))
              .collect::<Vec<_>>()
              .join("\n");
            eprintln!("{lines}");
          }
        }
      }
      Err(error) => {
        eprintln!("{}：{error:#}", style.bold_red("错误"));
        had_errors = true;
      }
    }
  }
  // Interactive errors do not kill the REPL. For a piped script, still report failure.
  if !interactive && had_errors {
    bail!("REPL 中有命令失败（已继续处理后续命令）");
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::path::PathBuf;

  fn parent() -> Cli {
    Cli {
      json: false,
      session_file: Some(PathBuf::from("parent-session.json")),
      pretty: false,
      width: None,
      codes: Default::default(),
      command: Command::Repl,
    }
  }
  fn command(line: &str) -> Cli {
    match parse_line(line, &parent()).unwrap() {
      Input::Command(cli) => *cli,
      _ => panic!("expected executable command"),
    }
  }

  #[test]
  fn short_commands_cover_every_operation() {
    assert!(matches!(command("c").command, Command::Courses { .. }));
    assert!(matches!(
      command("hw").command,
      Command::Assignments {
        command: AssignmentCommand::List {
          course_id: None,
          pending: false,
          all: false,
          include_submitted: false
        }
      }
    ));
    assert!(matches!(
      command("hw --include-submitted").command,
      Command::Assignments {
        command: AssignmentCommand::List {
          course_id: None,
          pending: false,
          all: false,
          include_submitted: true
        }
      }
    ));
    assert!(matches!(
      command("hw 123 --pending").command,
      Command::Assignments {
        command: AssignmentCommand::List {
          course_id: Some(123),
          pending: true,
          all: false,
          include_submitted: false
        }
      }
    ));
    assert!(matches!(
      command("show 45").command,
      Command::Assignments {
        command: AssignmentCommand::Show { activity_id: 45 }
      }
    ));
    assert!(matches!(
      command("his 45").command,
      Command::Assignments {
        command: AssignmentCommand::History { activity_id: 45 }
      }
    ));
    assert!(matches!(
      command("up answer.pdf").command,
      Command::Upload { .. }
    ));
    assert!(matches!(
      command("m 7").command,
      Command::Materials {
        command: MaterialCommand::List { course_id: 7 }
      }
    ));
    assert!(matches!(
      command("md 7 --all").command,
      Command::Materials {
        command: MaterialCommand::Download { all: true, .. }
      }
    ));
    assert!(matches!(
      command("v 7").command,
      Command::Recordings {
        command: RecordingCommand::List { course_id: 7 }
      }
    ));
    assert!(matches!(
      command("vs 8").command,
      Command::Recordings {
        command: RecordingCommand::Sources { lesson_id: 8 }
      }
    ));
    assert!(matches!(
      command("vd 8").command,
      Command::Recordings {
        command: RecordingCommand::Download { lesson_id: 8, .. }
      }
    ));
    assert!(matches!(command("me").command, Command::Status));
  }

  #[test]
  fn quoted_paths_and_comments_still_require_confirmation() {
    let cli = command(r#"send 123 -f "实验 报告.pdf" --comment '文字 说明' --dry-run"#);
    match cli.command {
      Command::Assignments {
        command:
          AssignmentCommand::Submit {
            activity_id,
            files,
            comment,
            dry_run,
            yes,
            ..
          },
      } => {
        assert_eq!(activity_id, 123);
        assert_eq!(files, vec![PathBuf::from("实验 报告.pdf")]);
        assert_eq!(comment.as_deref(), Some("文字 说明"));
        assert!(dry_run);
        assert!(!yes);
      }
      _ => panic!("wrong command"),
    }
    assert!(matches!(
      command("send 123 --comment answer").command,
      Command::Assignments {
        command: AssignmentCommand::Submit { yes: false, .. }
      }
    ));
    assert!(matches!(
      command("send 123 --comment answer --yes").command,
      Command::Assignments {
        command: AssignmentCommand::Submit { yes: true, .. }
      }
    ));
  }

  #[test]
  fn full_commands_and_global_options_remain_available() {
    assert!(command("--json hw").json);
    assert!(command("hw --json").json);
    assert!(matches!(
      command("xjtulms assignments list").command,
      Command::Assignments { .. }
    ));
    assert_eq!(command("me").session_file, parent().session_file);
    assert_eq!(
      command("--session-file other.json me").session_file,
      Some(PathBuf::from("other.json"))
    );
    assert_eq!(
      command("me --session-file=other.json").session_file,
      Some(PathBuf::from("other.json"))
    );
    let mut p = parent();
    p.json = true;
    let Input::Command(cli) = parse_line("hw", &p).unwrap() else {
      panic!()
    };
    assert!(cli.json);
    p.pretty = true;
    p.width = Some(80);
    let Input::Command(cli) = parse_line("me", &p).unwrap() else {
      panic!()
    };
    assert!(cli.pretty);
    assert_eq!(cli.width, Some(80));
  }

  #[test]
  fn banner_fits_the_terminal_without_wrapping() {
    let wide = banner(Style::PLAIN, Some(200));
    assert_eq!(
      wide,
      "xjtulms REPL · c 查课程 · hw 查未完成作业 · h 帮助 · q 退出"
    );
    assert_eq!(wide, banner(Style::PLAIN, None));
    assert_eq!(wide, banner(Style::PLAIN, Some(60)));
    let narrow = banner(Style::PLAIN, Some(40));
    assert_eq!(
      narrow,
      "xjtulms REPL\nc 查课程 · hw 查未完成作业 · h 帮助\nq 退出"
    );
    // Each key stays whole: below about 16 columns a key is wider than the terminal.
    assert_eq!(banner(Style::PLAIN, Some(20)).lines().count(), 4);
    for width in [200, 60, 40, 20, 16] {
      assert!(
        banner(Style::PLAIN, Some(width))
          .lines()
          .all(|line| line.width() < width),
        "{width} columns"
      );
    }
    assert_eq!(banner(Style::PLAIN, Some(14)).lines().count(), 5);
    let colored = banner(Style::COLOR, Some(40));
    assert!(colored.contains("\x1b[1mxjtulms REPL\x1b[0m\n\x1b[1mc\x1b[0m 查课程"));
  }

  #[test]
  fn table_width_comes_from_the_terminal_and_otherwise_from_columns() {
    let columns: Option<&std::ffi::OsStr> = Some(std::ffi::OsStr::new("120"));
    assert_eq!(columns_from(None, Some(100)), Some(100));
    assert_eq!(columns_from(columns, None), Some(120));
    assert_eq!(columns_from(Some(std::ffi::OsStr::new("9")), None), None);
    assert_eq!(columns_from(Some(std::ffi::OsStr::new("wide")), None), None);
    assert_eq!(columns_from(None, None), None);
  }

  #[test]
  fn help_exit_empty_and_errors_do_not_execute_commands() {
    for line in ["", "  ", "# comment"] {
      assert!(matches!(parse_line(line, &parent()).unwrap(), Input::Empty));
    }
    for line in ["h", "help", "?"] {
      assert!(matches!(parse_line(line, &parent()).unwrap(), Input::Help));
    }
    for line in ["q", "quit", "exit", ":q"] {
      assert!(matches!(parse_line(line, &parent()).unwrap(), Input::Exit));
    }
    for line in ["h hw", "hw --help", "help send", "--version"] {
      assert!(matches!(
        parse_line(line, &parent()).unwrap(),
        Input::Message(_)
      ));
    }
    for line in [
      "repl",
      "login --password-stdin",
      "up 'bad quote",
      "bad-command",
      "q extra",
    ] {
      assert!(parse_line(line, &parent()).is_err());
    }
  }

  #[test]
  fn highlighting_only_adds_escapes_and_keeps_the_text() {
    let colored = highlight_help(HELP, Style::COLOR);
    assert!(colored.contains("\x1b[1mhw [课程ID | --all] [--include-submitted]\x1b[0m\n"));
    assert!(colored.contains("  \x1b[1mme\x1b[0m                             登录状态"));
    // Continuation lines and prose are left alone.
    assert!(colored.contains("\n       [--comment 说明] [--dry-run]  可先预览，不上传、不提交"));
    assert_eq!(highlight_help(HELP, Style::PLAIN), HELP);
    let prompt = PromptStyle(Style::COLOR).highlight_prompt("lms> ", true);
    assert_eq!(prompt, "\x1b[1;36mlms\x1b[0m\x1b[2m> \x1b[0m");
    assert_eq!(
      PromptStyle(Style::PLAIN).highlight_prompt("lms> ", true),
      "lms> "
    );
  }

  #[test]
  fn operation_codes_stand_for_the_ids_of_the_last_lists() {
    let codes: codes::Shared = Default::default();
    {
      let mut lists = codes::lock(&codes);
      lists.set(codes::Kind::Course, vec![33608, 33599]);
      lists.set(codes::Kind::Homework, vec![1825034, 1748777]);
      lists.set(codes::Kind::Material, vec![8916062]);
      lists.set(codes::Kind::Recording, vec![1823735]);
    }
    let homework = codes::Kind::Homework;
    let course = codes::Kind::Course;
    let mut cli = command("show 1");
    assert_eq!(
      resolve_codes(&mut cli, &codes).unwrap(),
      vec![(homework, 1, 1748777)]
    );
    assert!(matches!(
      cli.command,
      Command::Assignments {
        command: AssignmentCommand::Show {
          activity_id: 1748777
        }
      }
    ));
    for line in ["his 0", "send 0 --dry-run --comment x"] {
      let mut cli = command(line);
      assert_eq!(resolve_codes(&mut cli, &codes).unwrap().len(), 1);
      assert!(matches!(
        cli.command,
        Command::Assignments {
          command: AssignmentCommand::Show {
            activity_id: 1825034
          } | AssignmentCommand::History {
            activity_id: 1825034
          } | AssignmentCommand::Submit {
            activity_id: 1825034,
            ..
          }
        }
      ));
    }
    // The same number is a course for `hw`, `m` and `v`.
    for line in ["hw 0", "m 0", "v 0"] {
      let mut cli = command(line);
      assert_eq!(
        resolve_codes(&mut cli, &codes).unwrap(),
        vec![(course, 0, 33608)]
      );
    }
    // `md` takes a course code and, after --id, a material code.
    let mut cli = command("md 1 --id 0");
    assert_eq!(
      resolve_codes(&mut cli, &codes).unwrap(),
      vec![(course, 1, 33599), (codes::Kind::Material, 0, 8916062)]
    );
    assert!(matches!(
      cli.command,
      Command::Materials {
        command: MaterialCommand::Download {
          course_id: 33599,
          id: Some(8916062),
          ..
        }
      }
    ));
    for line in ["vs 0", "vd 0"] {
      let mut cli = command(line);
      assert_eq!(
        resolve_codes(&mut cli, &codes).unwrap(),
        vec![(codes::Kind::Recording, 0, 1823735)]
      );
    }
    // A real ID is left alone, and so is a command without IDs.
    let mut cli = command("show 1789493");
    assert!(resolve_codes(&mut cli, &codes).unwrap().is_empty());
    let mut cli = command("hw --include-submitted");
    assert!(resolve_codes(&mut cli, &codes).unwrap().is_empty());
    let mut cli = command("md 0 --all");
    assert_eq!(
      resolve_codes(&mut cli, &codes).unwrap(),
      vec![(course, 0, 33608)]
    );
  }

  #[test]
  fn an_unknown_operation_code_is_an_error_before_any_request() {
    let codes: codes::Shared = Default::default();
    codes::lock(&codes).set(codes::Kind::Homework, vec![1825034]);
    let mut cli = command("show 1");
    assert_eq!(
      resolve_codes(&mut cli, &codes).unwrap_err().to_string(),
      "操作码 1 超出范围：最近一次 hw 共列出 1 项（0–0）"
    );
    let mut cli = command("v 0");
    assert_eq!(
      resolve_codes(&mut cli, &codes).unwrap_err().to_string(),
      "操作码 0 还没有对应的课程 ID：先运行 c"
    );
  }

  #[test]
  fn shell_expressions_are_literal_not_executed() {
    let cli = command("up '$(echo secret)'");
    let Command::Upload { file } = cli.command else {
      panic!()
    };
    assert_eq!(file, PathBuf::from("$(echo secret)"));
  }
}
