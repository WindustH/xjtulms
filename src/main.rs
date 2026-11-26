mod repl;

use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand, ValueEnum};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
  io::{self, IsTerminal, Read, Write},
  path::{Path, PathBuf},
};
use unicode_width::UnicodeWidthStr;
use xjtulms::{
  api::LmsClient,
  auth,
  download::{download, safe_filename},
  model::{self, terminal_text, text},
  session::{self, Session},
  style::Style,
  submission::{Submission, check_assignment},
  table::{Cell, Column, Emphasis, Table, Tone, truncate},
};
use zeroize::Zeroizing;

#[derive(Parser)]
#[command(
  version,
  about = "西安交通大学思源学堂 LMS CLI",
  long_about = "交大 LMS CLI：课程、作业、上传、课件和 RMS 课程录像。\n账号密码不会写入配置；只保存 LMS 会话。正式提交作业需要确认。"
)]
struct Cli {
  /// 输出 JSON，适合 jq/脚本；进度与提示写到 stderr
  #[arg(long, global = true)]
  json: bool,
  /// 会话文件路径（包含登录凭据，请妥善保护）
  #[arg(long, global = true, env = "XJTULMS_SESSION_FILE")]
  session_file: Option<PathBuf>,
  /// 交互模式（由 REPL 设置）：对齐表格并高亮
  #[arg(skip)]
  pretty: bool,
  /// 终端列数（REPL 每次执行命令前刷新）：对齐表格不超出这个宽度
  #[arg(skip)]
  width: Option<usize>,
  #[command(subcommand)]
  command: Command,
}

#[derive(Subcommand)]
enum Command {
  /// 交互式命令行：c 查课程，hw 查作业，h 帮助，q 退出
  Repl,
  /// 通过交大统一身份认证登录，或导入浏览器 Cookie
  Login {
    #[arg(short, long, env = "XJTULMS_USERNAME")]
    username: Option<String>,
    /// 从 stdin 读取密码；默认隐藏输入，也支持 XJTULMS_PASSWORD
    #[arg(long, conflicts_with = "cookie_file")]
    password_stdin: bool,
    /// 单行 Cookie 请求头或 Netscape cookies.txt；仅导入 LMS 的 Cookie
    #[arg(long, conflicts_with = "username")]
    cookie_file: Option<PathBuf>,
  },
  /// 检查登录状态（不输出 Cookie）
  Status,
  /// 删除本机保存的 LMS 会话，不注销浏览器/其他设备
  Logout,
  /// 默认列出本学期正在进行的课程，可按名称筛选
  Courses {
    /// 显示所有已选课程，包括历史、未开始及已结束的课程
    #[arg(long)]
    all: bool,
    #[arg(short, long)]
    search: Option<String>,
  },
  /// 作业列表、详情、历史记录和正式提交
  #[command(alias = "homework")]
  Assignments {
    #[command(subcommand)]
    command: AssignmentCommand,
  },
  /// 上传文件到个人资源库（不会提交作业）
  Upload { file: PathBuf },
  /// 课件列表与下载
  Materials {
    #[command(subcommand)]
    command: MaterialCommand,
  },
  /// RMS 课程录像列表、机位与下载
  Recordings {
    #[command(subcommand)]
    command: RecordingCommand,
  },
}

#[derive(Subcommand)]
enum AssignmentCommand {
  /// 列出本学期进行中课程未完成（未提交）的作业；传课程 ID 时只查这一门（自动翻页）
  List {
    /// 不指定则查询本学期进行中的课程；显式 ID 不受学期限制
    course_id: Option<u64>,
    /// 汇总所有学期、所有课程的作业
    #[arg(long, conflicts_with = "course_id")]
    all: bool,
    /// 只显示未完成（未提交）的作业；已是默认，保留给旧脚本
    #[arg(long, overrides_with = "include_submitted")]
    pending: bool,
    /// 同时列出已提交的作业
    #[arg(long)]
    include_submitted: bool,
  },
  /// 查看题目、截止时间、附件及我的最新提交/评分
  Show { activity_id: u64 },
  /// 查看我在此作业中的历次提交
  History { activity_id: u64 },
  /// 上传附件并正式提交；--dry-run 不执行任何上传/提交
  Submit {
    activity_id: u64,
    /// 本地文件，可重复指定
    #[arg(short, long = "file")]
    files: Vec<PathBuf>,
    /// 已上传的文件 ID，可重复指定
    #[arg(long = "upload-id")]
    upload_ids: Vec<u64>,
    /// 提交说明（与网页一样支持 HTML）
    #[arg(long, conflicts_with = "comment_file")]
    comment: Option<String>,
    /// 从 UTF-8 文件读取提交说明
    #[arg(long)]
    comment_file: Option<PathBuf>,
    #[arg(long)]
    dry_run: bool,
    /// 跳过确认，供明确要提交的脚本使用
    #[arg(short, long)]
    yes: bool,
  },
}

#[derive(Subcommand)]
enum MaterialCommand {
  List {
    course_id: u64,
  },
  /// 下载指定课程的课件；必须指定 --id 或 --all
  Download {
    course_id: u64,
    #[arg(long, required_unless_present = "all", conflicts_with = "all")]
    id: Option<u64>,
    #[arg(long)]
    all: bool,
    #[arg(short, long, default_value = "downloads")]
    output: PathBuf,
    #[arg(long)]
    overwrite: bool,
  },
}

#[derive(Clone, Copy, ValueEnum)]
enum Track {
  All,
  Instructor,
  Encoder,
}
impl Track {
  fn matches(self, video: &Value) -> bool {
    match self {
      Self::All => true,
      Self::Instructor => video["label"] == "INSTRUCTOR",
      Self::Encoder => video["label"] == "ENCODER",
    }
  }
}
#[derive(Subcommand)]
enum RecordingCommand {
  /// 列出课程已发布的录像活动（不是直播 ID）
  List { course_id: u64 },
  /// 查看某节录像可用的机位和大小，不显示临时令牌
  Sources { lesson_id: u64 },
  /// 下载某节录像；默认电脑/PPT 画面，--track all 下载所有机位
  Download {
    lesson_id: u64,
    #[arg(long, value_enum, default_value = "encoder")]
    track: Track,
    #[arg(short, long, default_value = "downloads")]
    output: PathBuf,
    #[arg(long)]
    overwrite: bool,
  },
}

#[tokio::main]
async fn main() {
  let cli = Cli::parse();
  let result = if matches!(&cli.command, Command::Repl) {
    repl::run(cli).await
  } else {
    run_with_cancel(cli).await
  };
  if let Err(err) = result {
    eprintln!("错误：{err:#}");
    std::process::exit(1);
  }
}

async fn run_with_cancel(cli: Cli) -> Result<()> {
  tokio::select! {
    result=run(cli)=>result,
    _=tokio::signal::ctrl_c()=>Err(anyhow::anyhow!("操作被取消；若正在提交作业，请先在网站核对状态，不要直接重试")),
  }
}

fn json_output(value: &impl Serialize) -> Result<()> {
  let stdout = io::stdout();
  let mut out = stdout.lock();
  serde_json::to_writer_pretty(&mut out, value)?;
  writeln!(out)?;
  Ok(())
}
fn line_prompt(message: &str) -> Result<String> {
  ensure!(io::stdin().is_terminal(), "非交互终端：请明确提供所需参数");
  let config = rustyline::Config::builder()
    .behavior(rustyline::Behavior::PreferTerm)
    .build();
  let mut editor = rustyline::DefaultEditor::with_config(config)?;
  let line = editor.readline(message).context("输入已取消")?;
  Ok(line.trim().to_owned())
}
fn show_profile(profile: &Value, as_json: bool, view: View) -> Result<()> {
  let safe = json!({"id":profile["id"],"name":profile["name"],"user_no":profile["user_no"]});
  if as_json {
    json_output(&safe)
  } else {
    println!(
      "{}：{}（{}），用户 ID {}",
      view.style.green("已登录"),
      terminal_text(&text(profile, "name")),
      text(profile, "user_no"),
      text(profile, "id")
    );
    Ok(())
  }
}

async fn run(cli: Cli) -> Result<()> {
  let session_path = cli
    .session_file
    .clone()
    .map(Ok)
    .unwrap_or_else(session::default_path)?;
  match &cli.command {
    Command::Login {
      username,
      password_stdin,
      cookie_file,
    } => {
      let mut client = if let Some(path) = cookie_file {
        let cookie = session::cookie_from_file(path)?;
        LmsClient::new(Some(&Session {
          version: 1,
          cookie,
          user_id: 0,
        }))?
      } else {
        LmsClient::new(None)?
      };
      if cookie_file.is_none() {
        let username = username
          .clone()
          .map(Ok)
          .unwrap_or_else(|| line_prompt("学号/NetID："))?;
        let password = if *password_stdin {
          let mut value = Zeroizing::new(String::new());
          io::stdin().take(64 * 1024).read_to_string(&mut value)?;
          Zeroizing::new(value.trim_end_matches(['\r', '\n']).to_owned())
        } else if let Ok(value) = std::env::var("XJTULMS_PASSWORD") {
          Zeroizing::new(value)
        } else {
          ensure!(
            io::stdin().is_terminal(),
            "非交互登录请使用 --password-stdin 或 XJTULMS_PASSWORD"
          );
          Zeroizing::new(rpassword::prompt_password("密码（不回显）：")?)
        };
        auth::login(&mut client, &username, &password).await?;
      }
      let profile = client.profile().await?;
      client.user_id = profile["id"].as_u64().context("用户 ID 缺失")?;
      client.snapshot()?.save(&session_path)?;
      show_profile(&profile, cli.json, View::new(cli.pretty, cli.width))?;
      if !cli.json {
        eprintln!("会话已保存：{}（不保存密码）", session_path.display());
      }
      return Ok(());
    }
    Command::Logout => {
      match std::fs::remove_file(&session_path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
      }
      if cli.json {
        json_output(&json!({"logged_out_locally":true}))?;
      } else {
        println!("本机会话已删除。浏览器会话不受影响。");
      }
      return Ok(());
    }
    Command::Repl => anyhow::bail!("已处于 REPL 中，不能嵌套启动"),
    _ => {}
  }
  let saved = Session::load(&session_path)?;
  let client = LmsClient::new(Some(&saved))?;
  let result = execute(
    &client,
    &cli.command,
    cli.json,
    View::new(cli.pretty, cli.width),
  )
  .await;
  // Preserve rotated LMS cookies even after a read or a partially failed operation.
  if let Ok(current) = client.snapshot() {
    if let Err(e) = current.save(&session_path) {
      eprintln!("警告：会话更新保存失败：{e}");
    }
  }
  result
}

/// How human-readable output is rendered.
#[derive(Clone, Copy)]
struct View {
  /// Aligned tables for the interactive REPL; one-shot commands keep tab-separated lines.
  aligned: bool,
  style: Style,
  /// Terminal width in columns; an aligned table is cut to fit it instead of wrapping.
  width: Option<usize>,
}

impl View {
  /// Plain output: no alignment changes, no escape sequences.
  const PLAIN: Self = Self {
    aligned: false,
    style: Style::PLAIN,
    width: None,
  };

  /// `pretty` is set by the REPL; color is then decided by the terminal and the environment.
  fn new(pretty: bool, width: Option<usize>) -> Self {
    if pretty {
      Self {
        aligned: true,
        style: Style::interactive(),
        width,
      }
    } else {
      Self::PLAIN
    }
  }
}

/// A dim note made of parts joined by `；`. When the terminal is too narrow for one line,
/// each part gets its own line (cut to the width), so the note itself never wraps.
fn note(parts: &[&str], style: Style, width: Option<usize>) -> String {
  let joined = parts.join("；");
  let room = width.map_or(usize::MAX, |w| w.saturating_sub(1).max(1));
  let lines: Vec<String> = if joined.width() <= room {
    vec![joined]
  } else {
    parts.iter().map(|part| truncate(part, room)).collect()
  };
  lines
    .iter()
    .map(|line| style.dim(line))
    .collect::<Vec<_>>()
    .join("\n")
}

/// Print a table, or a dim note when there is nothing to list.
fn print_table(table: &Table, view: View, empty: &str) {
  if table.is_empty() {
    println!("{}", view.style.dim(empty));
  } else {
    print!("{}", table.render(view.style, view.width));
    if view.width.is_some_and(|width| !table.fits(width)) {
      println!(
        "{}",
        note(
          &[
            "… 表示因终端宽度被截断的内容",
            "加宽终端或用 --json 查看完整内容",
          ],
          view.style,
          view.width
        )
      );
    }
  }
}

async fn execute(client: &LmsClient, command: &Command, as_json: bool, view: View) -> Result<()> {
  match command {
    Command::Status => show_profile(&client.profile().await?, as_json, view)?,
    Command::Courses { search, all } => {
      let mut courses = client.selected_courses(*all).await?;
      if let Some(query) = search {
        courses.retain(|c| {
          text(c, "name")
            .to_lowercase()
            .contains(&query.to_lowercase())
        });
      }
      if as_json {
        json_output(&courses)?;
      } else if view.aligned {
        print_table(&course_table(&courses), view, "没有符合条件的课程。");
      } else {
        println!("课程 ID\t课程名称\t所属学期");
        for c in courses {
          println!(
            "{}\t{}\t{}",
            text(&c, "id"),
            terminal_text(&text(&c, "name")),
            terminal_text(&model::semester_label(&c))
          );
        }
      }
    }
    Command::Upload { file } => {
      let result = client.upload(file).await?;
      if as_json {
        json_output(&result)?;
      } else {
        println!(
          "{}：ID {}  {}（未提交作业）",
          view.style.green("上传成功"),
          text(&result, "id"),
          terminal_text(&text(&result, "name"))
        );
      }
    }
    Command::Assignments { command } => assignments(client, command, as_json, view).await?,
    Command::Materials { command } => materials(client, command, as_json, view).await?,
    Command::Recordings { command } => recordings(client, command, as_json, view).await?,
    Command::Login { .. } | Command::Logout | Command::Repl => unreachable!(),
  }
  Ok(())
}

fn course_table(courses: &[Value]) -> Table {
  let mut table = Table::new(&[
    Column::left("课程 ID").tone(Tone::Cyan),
    Column::flex("课程名称").tone(Tone::Blue),
    Column::flex("所属学期").tone(Tone::Magenta),
  ]);
  for c in courses {
    table.push(vec![
      Cell::new(text(c, "id")),
      Cell::new(terminal_text(&text(c, "name"))),
      Cell::new(terminal_text(&model::semester_label(c))),
    ]);
  }
  table
}

/// Returns the kept assignments and how many submitted ones the default filter hid.
async fn assignment_list(
  client: &LmsClient,
  course_id: Option<u64>,
  pending_only: bool,
  all: bool,
) -> Result<(Vec<Value>, usize)> {
  let mut list = match course_id {
    Some(id) => client.assignments(id).await?,
    None => client.scoped_assignments(all).await?,
  };
  let total = list.len();
  if pending_only {
    list.retain(|a| a["submitted"] != true);
  }
  let hidden = total - list.len();
  Ok((list, hidden))
}

/// Unfinished homework is highlighted by urgency: overdue in red, due within three days
/// in yellow. Submitted homework is green; a pending homework with time left has no highlight,
/// so it shows the color of its column.
fn assignment_status(a: &Value, now: chrono::DateTime<chrono::Utc>) -> (&'static str, Emphasis) {
  if a["submitted"] == true {
    return ("已提交", Emphasis::Green);
  }
  let due = model::deadline(a)
    .as_str()
    .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
    .map(|due| due.with_timezone(&chrono::Utc));
  let emphasis = match due {
    Some(due) if due < now => Emphasis::Red,
    Some(due) if due - now <= chrono::Duration::hours(72) => Emphasis::Yellow,
    _ => Emphasis::Plain,
  };
  ("未提交", emphasis)
}

/// The due date follows the status highlight, but a submitted homework's date has none
/// (it then takes the color of the column).
fn deadline_emphasis(emphasis: Emphasis) -> Emphasis {
  match emphasis {
    Emphasis::Green => Emphasis::Plain,
    other => other,
  }
}

/// Columns of one course's homework. Identifiers, dates and names carry the color of their
/// column; the status keeps the urgency highlight and the title stays uncolored.
fn assignment_columns() -> Vec<Column> {
  vec![
    Column::left("作业 ID").tone(Tone::Cyan),
    Column::left("提交状态"),
    Column::left("截止时间（北京时间）").tone(Tone::Magenta),
    Column::flex("标题"),
  ]
}

fn assignment_table(list: &[Value], by_course: bool, now: chrono::DateTime<chrono::Utc>) -> Table {
  let mut columns = Vec::new();
  if by_course {
    columns.extend([
      Column::left("课程 ID").tone(Tone::Cyan),
      Column::flex("课程名称").tone(Tone::Blue),
    ]);
  }
  columns.extend(assignment_columns());
  let mut table = Table::new(&columns);
  let mut course = None;
  for a in list {
    let mut row = Vec::new();
    if by_course {
      // The list is grouped by course: show the course only when it changes.
      let id = text(a, "course_id");
      if course.as_ref().is_none_or(|seen| *seen != id) {
        course = Some(id.clone());
        row.extend([
          Cell::new(id),
          Cell::new(terminal_text(&text(a, "course_name"))),
        ]);
      } else {
        row.extend([Cell::new(""), Cell::new("")]);
      }
    }
    let (status, emphasis) = assignment_status(a, now);
    row.extend([
      Cell::new(text(a, "id")),
      Cell::emphasized(status, emphasis),
      Cell::emphasized(
        model::beijing_time(model::deadline(a)),
        deadline_emphasis(emphasis),
      ),
      Cell::new(terminal_text(&text(a, "title"))),
    ]);
    table.push(row);
  }
  table
}

async fn assignments(
  client: &LmsClient,
  command: &AssignmentCommand,
  as_json: bool,
  view: View,
) -> Result<()> {
  match command {
    AssignmentCommand::List {
      course_id,
      pending,
      all,
      include_submitted,
    } => {
      // Unfinished (unsubmitted) homework is the default; `--pending` is kept for older scripts.
      let pending_only = !*include_submitted || *pending;
      let (list, hidden) = assignment_list(client, *course_id, pending_only, *all).await?;
      if as_json {
        json_output(&list)?;
      } else if view.aligned {
        print_table(
          &assignment_table(&list, course_id.is_none(), chrono::Utc::now()),
          view,
          if pending_only {
            "没有未完成的作业。"
          } else {
            "没有作业。"
          },
        );
        if hidden > 0 {
          println!(
            "{}",
            note(
              &[
                &format!("已隐藏 {hidden} 项已提交作业"),
                "加 --include-submitted 可查看",
              ],
              view.style,
              view.width
            )
          );
        }
      } else {
        if course_id.is_none() {
          print!("课程 ID\t课程名称\t");
        }
        println!("作业 ID\t提交状态\t截止时间（北京时间）\t标题");
        for a in list {
          let status = if a["submitted"] == true {
            "已提交"
          } else {
            "未提交"
          };
          let end = model::deadline(&a);
          if course_id.is_none() {
            print!(
              "{}\t{}\t",
              text(&a, "course_id"),
              terminal_text(&text(&a, "course_name"))
            );
          }
          println!(
            "{}\t{}\t{}\t{}",
            text(&a, "id"),
            status,
            model::beijing_time(end),
            terminal_text(&text(&a, "title"))
          );
        }
      }
    }
    AssignmentCommand::Show { activity_id } => {
      let a = client.assignment(*activity_id).await?;
      ensure!(a["type"] == "homework", "该活动不是作业");
      ensure!(
        a["submit_by_group"] != true,
        "小组作业请在网页端查看提交记录（当前 CLI 只读取个人提交）"
      );
      let submitted = client.my_submission(*activity_id).await?;
      if as_json {
        json_output(&json!({"activity":a,"my_submission":submitted}))?;
      } else {
        let (_, emphasis) = assignment_status(&a, chrono::Utc::now());
        let due =
          deadline_emphasis(emphasis).paint(view.style, &model::beijing_time(model::deadline(&a)));
        println!(
          "{}  [{}]\n{}：{}\n{}：{}",
          view.style.bold(&terminal_text(&text(&a, "title"))),
          activity_id,
          view.style.bold("开始"),
          model::beijing_time(&a["start_time"]),
          view.style.bold("截止"),
          due
        );
        println!(
          "\n{}：\n{}",
          view.style.bold("题目"),
          model::plain_html(a["data"]["description"].as_str().unwrap_or(""))
            .lines()
            .map(terminal_text)
            .collect::<Vec<_>>()
            .join("\n")
        );
        println!("\n{}：", view.style.bold("题目附件"));
        if let Some(uploads) = a["uploads"].as_array() {
          for u in uploads {
            println!("  {}  {}", text(u, "id"), terminal_text(&text(u, "name")));
          }
        }
        println!(
          "\n{}：",
          view.style.bold("我的提交（含附件/评分/教师评语）")
        );
        json_output(&submitted)?;
      }
    }
    AssignmentCommand::History { activity_id } => {
      json_output(&client.submission_history(*activity_id).await?)?;
    }
    AssignmentCommand::Submit {
      activity_id,
      files,
      upload_ids,
      comment,
      comment_file,
      dry_run,
      yes,
    } => {
      let comment = if let Some(path) = comment_file {
        std::fs::read_to_string(path).context("无法读取提交说明")?
      } else {
        comment.clone().unwrap_or_default()
      };
      ensure!(
        !files.is_empty() || !upload_ids.is_empty() || !comment.trim().is_empty(),
        "请提供 --file、--upload-id 或 --comment；不能提交空作业"
      );
      ensure!(upload_ids.iter().all(|x| *x > 0), "附件 ID 必须大于 0");
      // Validate all local files before allocating or uploading any server resource.
      for path in files {
        validate_file(path)?;
      }
      let a = client.assignment(*activity_id).await?;
      check_assignment(&a)?;
      let plan = json!({"dry_run":dry_run,"activity_id":activity_id,"title":a["title"],"course_id":a["course_id"],
                "deadline":model::deadline(&a),"existing_submission_count":a["user_submit_count"],
                "local_files":files,"upload_ids":upload_ids,"comment":comment,
                "note":"本次附件列表独立于历史提交，不会自动合并上一版附件"});
      if *dry_run {
        json_output(&plan)?;
        return Ok(());
      }
      eprintln!(
        "{}：{} [{}]；本地附件 {} 个，已有附件 {} 个。",
        view.style.bold_yellow("即将正式提交"),
        terminal_text(&text(&a, "title")),
        activity_id,
        files.len(),
        upload_ids.len()
      );
      eprintln!(
        "{}：{}；每次提交是独立版本，不会自动附带上一版附件。",
        view.style.dim("已有提交次数"),
        text(&a, "user_submit_count")
      );
      if !*yes {
        ensure!(
          io::stdin().is_terminal(),
          "非交互模式拒绝提交：先使用 --dry-run 确认，再显式添加 --yes"
        );
        let answer = line_prompt(&format!("输入作业 ID {activity_id} 确认（其他输入取消）："))?;
        ensure!(
          answer == activity_id.to_string(),
          "已取消，未上传/提交任何文件"
        );
      }
      let mut ids = upload_ids.clone();
      for file in files {
        let result = client.upload(file).await?;
        let id = result["id"].as_u64().context("上传缺少 ID")?;
        eprintln!("附件上传完成：{id}");
        ids.push(id);
      }
      let payload = Submission::new(comment, ids);
      let receipt = client
        .submit(*activity_id, &payload)
        .await
        .context("正式提交未能确认成功；请先查看 assignments show/history 或网站，避免重复提交")?;
      if as_json {
        json_output(&receipt)?;
      } else {
        println!(
          "{}。提交回执 ID：{}",
          view.style.green("作业提交成功"),
          text(&receipt["submission"], "id")
        );
        println!(
          "{}",
          view.style.dim(&format!(
            "可运行 xjtulms assignments show {activity_id} 核对。"
          ))
        );
      }
    }
  }
  Ok(())
}

fn material_table(files: &[model::Material]) -> Table {
  let mut table = Table::new(&[
    Column::left("文件 ID").tone(Tone::Cyan),
    Column::right("字节数"),
    Column::flex("文件名"),
  ]);
  for file in files {
    table.push(vec![
      Cell::new(file.id.to_string()),
      Cell::new(file.size.to_string()),
      Cell::new(terminal_text(&file.name)),
    ]);
  }
  table
}

fn recording_table(activities: &[Value]) -> Table {
  let mut table = Table::new(&[
    Column::left("录像活动 ID").tone(Tone::Cyan),
    Column::left("开始时间（北京时间）").tone(Tone::Magenta),
    Column::flex("标题"),
  ]);
  for a in activities {
    table.push(vec![
      Cell::new(text(a, "id")),
      Cell::new(model::beijing_time(&a["start_time"])),
      Cell::new(terminal_text(&text(a, "title"))),
    ]);
  }
  table
}

fn validate_file(path: &Path) -> Result<()> {
  let meta = std::fs::metadata(path).with_context(|| format!("无法读取文件 {}", path.display()))?;
  ensure!(
    meta.is_file() && meta.len() > 0,
    "文件不是非空普通文件：{}",
    path.display()
  );
  ensure!(
    path.file_name().and_then(|n| n.to_str()).is_some(),
    "文件名必须为 UTF-8"
  );
  std::fs::File::open(path).context("上传文件没有读取权限")?;
  Ok(())
}

async fn materials(
  client: &LmsClient,
  command: &MaterialCommand,
  as_json: bool,
  view: View,
) -> Result<()> {
  let course = match command {
    MaterialCommand::List { course_id } | MaterialCommand::Download { course_id, .. } => *course_id,
  };
  let mut list = model::materials(&client.activities(course).await?);
  match command {
    MaterialCommand::List { .. } => {
      if as_json {
        json_output(&list)?;
      } else if view.aligned {
        print_table(&material_table(&list), view, "没有课件。");
      } else {
        println!("文件 ID\t字节数\t文件名");
        for file in list {
          println!("{}\t{}\t{}", file.id, file.size, terminal_text(&file.name));
        }
      }
    }
    MaterialCommand::Download {
      id,
      output,
      overwrite,
      ..
    } => {
      if let Some(id) = id {
        list.retain(|f| f.id == *id);
      }
      ensure!(!list.is_empty(), "未找到课件，请先运行 materials list");
      let mut results = Vec::new();
      let mut failed = Vec::new();
      for file in list {
        let path = output.join(course.to_string()).join(format!(
          "{}-{}",
          file.id,
          safe_filename(&file.name)
        ));
        let result = async {
          ensure!(
            *overwrite || !path.try_exists()?,
            "文件已存在，使用 --overwrite 覆盖"
          );
          let url = client.file_url(file.id).await?;
          download(&client.http, url, &path, *overwrite, as_json).await
        }
        .await;
        match result {
          Ok(d) => {
            if !as_json {
              println!("{}：{}", view.style.green("已下载"), d.path.display());
            }
            results.push(d);
          }
          Err(e) => {
            eprintln!("课件 {} 下载失败：{e:#}", file.id);
            failed.push(json!({"id":file.id,"error":format!("{e:#}")}));
          }
        }
      }
      if as_json {
        json_output(&json!({"downloaded":results,"failed":failed}))?;
      }
      ensure!(failed.is_empty(), "{} 个课件未下载成功", failed.len());
    }
  }
  Ok(())
}

async fn recordings(
  client: &LmsClient,
  command: &RecordingCommand,
  as_json: bool,
  view: View,
) -> Result<()> {
  match command {
    RecordingCommand::List { course_id } => {
      let list: Vec<_> = client
        .activities(*course_id)
        .await?
        .into_iter()
        .filter(|a| a["type"] == "lesson")
        .collect();
      if as_json {
        json_output(&list)?;
      } else if view.aligned {
        print_table(&recording_table(&list), view, "没有录像。");
      } else {
        println!("录像活动 ID\t开始时间（北京时间）\t标题");
        for a in list {
          println!(
            "{}\t{}\t{}",
            text(&a, "id"),
            model::beijing_time(&a["start_time"]),
            terminal_text(&text(&a, "title"))
          );
        }
      }
    }
    RecordingCommand::Sources { lesson_id } => {
      let list = client.recording_sources(*lesson_id).await?;
      let safe:Vec<_>=list.iter().map(|v|json!({"id":v["id"],"label":v["label"],"size":v["size"],"mute":v["mute"],"is_best_audio":v["is_best_audio"],"downloadable":v["download_url"].as_str().is_some_and(|s|!s.is_empty())})).collect();
      json_output(&safe)?;
    }
    RecordingCommand::Download {
      lesson_id,
      track,
      output,
      overwrite,
    } => {
      let activity = client.activity(*lesson_id).await?;
      ensure!(
        activity["type"] == "lesson",
        "请使用 recordings list 返回的录像活动 ID，而不是直播 ID"
      );
      let videos: Vec<_> = client
        .recording_sources(*lesson_id)
        .await?
        .into_iter()
        .filter(|v| track.matches(v))
        .collect();
      ensure!(
        !videos.is_empty(),
        "没有找到所选机位；用 recordings sources 查看可用机位"
      );
      let mut results = Vec::new();
      for video in videos {
        let url = video["download_url"]
          .as_str()
          .filter(|s| !s.is_empty())
          .context("平台未提供该机位的下载链接，可能未授权下载")?;
        let url = url::Url::parse(url)?;
        ensure!(
          url.path().to_ascii_lowercase().ends_with(".mp4"),
          "当前支持 RMS 提供的 MP4 下载；该流不是 MP4，不会尝试破解 DRM 或把播放列表保存为 MP4"
        );
        let title = safe_filename(&text(&activity, "title"));
        let label = safe_filename(&text(&video, "label"));
        let path = output
          .join(lesson_id.to_string())
          .join(safe_filename(&format!(
            "{lesson_id}-{}-{label}-{title}.mp4",
            text(&video, "id")
          )));
        let result = download(&client.http, url, &path, *overwrite, as_json).await?;
        if !as_json {
          println!("{}：{}", view.style.green("已下载"), result.path.display());
        }
        results.push(result);
      }
      if as_json {
        json_output(&results)?;
      }
    }
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;
  use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{method, path},
  };

  #[test]
  fn cli_contracts() {
    use clap::CommandFactory;
    Cli::command().debug_assert();
    assert!(Cli::try_parse_from(["xjtulms", "materials", "download", "1"]).is_err());
    assert!(
      Cli::try_parse_from([
        "xjtulms",
        "materials",
        "download",
        "1",
        "--id",
        "2",
        "--all"
      ])
      .is_err()
    );
    assert!(
      Cli::try_parse_from([
        "xjtulms",
        "login",
        "--cookie-file",
        "cookies",
        "--password-stdin"
      ])
      .is_err()
    );
    assert!(
      Cli::try_parse_from([
        "xjtulms",
        "assignments",
        "submit",
        "1",
        "--comment",
        "answer",
        "--comment-file",
        "x"
      ])
      .is_err()
    );
    assert!(Cli::try_parse_from(["xjtulms", "assignments", "list", "1", "--json"]).is_ok());
  }

  #[test]
  fn assignment_course_id_is_optional() {
    let c = Cli::try_parse_from(["xjtulms", "assignments", "list", "--pending"]).unwrap();
    assert!(matches!(
      c.command,
      Command::Assignments {
        command: AssignmentCommand::List {
          course_id: None,
          pending: true,
          all: false,
          include_submitted: false
        }
      }
    ));
    let c = Cli::try_parse_from(["xjtulms", "homework", "list", "7"]).unwrap();
    assert!(matches!(
      c.command,
      Command::Assignments {
        command: AssignmentCommand::List {
          course_id: Some(7),
          pending: false,
          all: false,
          include_submitted: false
        }
      }
    ));
  }

  #[test]
  fn unfinished_homework_is_the_default() {
    // True when submitted homework is filtered out, i.e. only unfinished homework is listed.
    let pending_only = |args: &[&str]| match Cli::try_parse_from(
      std::iter::once("xjtulms").chain(args.iter().copied()),
    )
    .unwrap()
    .command
    {
      Command::Assignments {
        command:
          AssignmentCommand::List {
            pending,
            include_submitted,
            ..
          },
      } => !include_submitted || pending,
      _ => panic!("not an assignment list"),
    };
    let unfinished: [&[&str]; 4] = [
      &["assignments", "list"],
      &["assignments", "list", "7"],
      &["assignments", "list", "--all"],
      &["assignments", "list", "--pending"],
    ];
    for args in unfinished {
      assert!(pending_only(args), "{args:?}");
    }
    assert!(!pending_only(&[
      "assignments",
      "list",
      "--include-submitted"
    ]));
    // When both are given, the last one wins.
    assert!(!pending_only(&[
      "assignments",
      "list",
      "--pending",
      "--include-submitted"
    ]));
    assert!(pending_only(&[
      "assignments",
      "list",
      "--include-submitted",
      "--pending"
    ]));
  }

  #[tokio::test]
  async fn pending_filter_works_for_all_courses_and_one_course() {
    let s = MockServer::start().await;
    Mock::given(method("GET"))
      .and(path("/api/my-courses"))
      .respond_with(
        ResponseTemplate::new(200)
          .set_body_json(json!({"courses":[{"id":7,"name":"课一"},{"id":8,"name":"课二"}]})),
      )
      .expect(2)
      .mount(&s)
      .await;
    for id in [7, 8] {
      Mock::given(method("GET"))
        .and(path(format!("/api/courses/{id}/homework-activities")))
        .respond_with(
          ResponseTemplate::new(200).set_body_json(json!({"homework_activities":[
          {"id":id*10+1,"submitted":true},{"id":id*10+2,"submitted":false}
        ],"total":2})),
        )
        .expect(if id == 7 { 3 } else { 2 })
        .mount(&s)
        .await;
    }
    let c = LmsClient::for_test(s.uri().parse().unwrap(), 42).unwrap();
    // Default: unfinished homework of the current term.
    let (unfinished, hidden) = assignment_list(&c, None, true, true).await.unwrap();
    assert_eq!(hidden, 2);
    assert_eq!(unfinished.len(), 2);
    assert_eq!(unfinished[0]["id"], 72);
    assert_eq!(unfinished[1]["id"], 82);
    assert_eq!(unfinished[0]["course_name"], "课一");
    let (single, hidden) = assignment_list(&c, Some(7), true, false).await.unwrap();
    assert_eq!(single, vec![json!({"id":72,"submitted":false})]);
    assert_eq!(hidden, 1);
    // --include-submitted keeps everything and hides nothing.
    let (everything, hidden) = assignment_list(&c, None, false, true).await.unwrap();
    assert_eq!(everything.len(), 4);
    assert_eq!(hidden, 0);
  }

  fn utc(iso: &str) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::parse_from_rfc3339(iso)
      .unwrap()
      .with_timezone(&chrono::Utc)
  }

  #[test]
  fn unfinished_homework_is_highlighted_by_urgency() {
    let now = utc("2026-11-26T08:00:00Z");
    let homework = |submitted: bool, deadline: Option<&str>| json!({"submitted": submitted, "deadline": deadline});
    assert_eq!(
      assignment_status(&homework(false, Some("2026-11-25T15:59:00Z")), now),
      ("未提交", Emphasis::Red)
    );
    assert_eq!(
      assignment_status(&homework(false, Some("2026-11-29T08:00:00Z")), now),
      ("未提交", Emphasis::Yellow)
    );
    // One second past the three-day window is no longer "due soon".
    assert_eq!(
      assignment_status(&homework(false, Some("2026-11-29T08:00:01Z")), now),
      ("未提交", Emphasis::Plain)
    );
    assert_eq!(
      assignment_status(&homework(false, None), now),
      ("未提交", Emphasis::Plain)
    );
    assert_eq!(
      assignment_status(&homework(true, Some("2026-11-01T15:59:00Z")), now),
      ("已提交", Emphasis::Green)
    );
    assert_eq!(deadline_emphasis(Emphasis::Green), Emphasis::Plain);
    assert_eq!(deadline_emphasis(Emphasis::Red), Emphasis::Red);
  }

  #[test]
  fn assignment_table_is_aligned_and_names_a_course_once() {
    let list = vec![
      json!({"id":1,"course_id":7,"course_name":"课一","submitted":false,"deadline":"2026-12-25T15:59:00Z","title":"网络协议\n作业"}),
      json!({"id":2,"course_id":7,"course_name":"课一","submitted":false,"deadline":"2026-11-20T15:59:00Z","title":"第二章作业"}),
      json!({"id":3,"course_id":8,"course_name":"计算机组成原理","submitted":true,"deadline":"2026-11-01T15:59:00Z","title":"第一章作业"}),
    ];
    let table = assignment_table(&list, true, utc("2026-11-26T08:00:00Z"));
    let plain = table.render(Style::PLAIN, None);
    let colored = table.render(Style::COLOR, None);
    // Color never changes the layout: dropping the escape sequences gives the plain table.
    let strip = |text: &str| {
      let mut out = String::new();
      for (i, part) in text.split('\x1b').enumerate() {
        if i == 0 {
          out.push_str(part);
        } else {
          out.push_str(part.split_once('m').map_or("", |(_, rest)| rest));
        }
      }
      out
    };
    assert_eq!(strip(&colored), plain);
    assert!(colored.contains("\x1b[1;31m未提交\x1b[0m"));
    assert!(colored.contains("\x1b[32m已提交\x1b[0m"));
    let lines: Vec<&str> = plain.lines().collect();
    assert_eq!(lines.len(), 5, "header, rule and three one-line rows");
    assert!(lines[2].contains("网络协议 作业"));
    assert_eq!(plain.matches("课一").count(), 1);
    // Display column at which `needle` starts.
    let column =
      |line: &str, needle: &str| line.find(needle).map_or(usize::MAX, |i| line[..i].width());
    let status = column(lines[0], "提交状态");
    assert_eq!(column(lines[2], "未提交"), status);
    assert_eq!(column(lines[3], "未提交"), status);
    assert_eq!(column(lines[4], "已提交"), status);
    assert_eq!(
      column(lines[2], "网络协议 作业"),
      column(lines[4], "第一章作业")
    );
    // Without course columns the first column is the assignment ID.
    let single =
      assignment_table(&list, false, utc("2026-11-26T08:00:00Z")).render(Style::PLAIN, None);
    assert!(single.lines().next().unwrap().starts_with("作业 ID"));
    assert!(single.lines().nth(2).unwrap().starts_with("1 "));
  }

  #[test]
  fn notes_take_one_line_or_one_line_per_part() {
    let parts = ["已隐藏 17 项已提交作业", "加 --include-submitted 可查看"];
    let wide = note(&parts, Style::PLAIN, Some(80));
    assert_eq!(
      wide,
      "已隐藏 17 项已提交作业；加 --include-submitted 可查看"
    );
    assert_eq!(wide, note(&parts, Style::PLAIN, None));
    let narrow = note(&parts, Style::PLAIN, Some(40));
    assert_eq!(
      narrow,
      "已隐藏 17 项已提交作业\n加 --include-submitted 可查看"
    );
    assert!(narrow.lines().all(|l| l.width() <= 39));
    let tiny = note(&parts, Style::PLAIN, Some(12));
    assert_eq!(tiny.lines().count(), 2);
    assert!(tiny.lines().all(|l| l.width() <= 11 && l.ends_with('…')));
    let colored = note(&parts, Style::COLOR, Some(80));
    assert!(colored.starts_with("\x1b[2m") && colored.ends_with("\x1b[0m"));
  }

  #[test]
  fn assignment_table_fits_a_narrow_terminal() {
    let list = vec![json!({
      "id": 1789493,
      "course_id": 33608,
      "course_name": "操作系统原理I",
      "submitted": false,
      "deadline": "2026-11-26T15:59:00Z",
      "title": "ch11-File-System-Implementation",
    })];
    let table = assignment_table(&list, true, utc("2026-11-26T08:00:00Z"));
    let colored = table.render(Style::COLOR, Some(90));
    let strip = |text: &str| {
      let mut out = String::new();
      for (i, part) in text.split('\x1b').enumerate() {
        if i == 0 {
          out.push_str(part);
        } else {
          out.push_str(part.split_once('m').map_or("", |(_, rest)| rest));
        }
      }
      out
    };
    let plain = strip(&colored);
    assert_eq!(plain, table.render(Style::PLAIN, Some(90)));
    assert!(plain.lines().all(|l| l.width() <= 90));
    assert!(plain.lines().nth(2).unwrap().contains('…'));
    assert!(plain.contains("1789493") && plain.contains("未提交") && plain.contains("23:59"));
    // Without a width the same table is not cut.
    assert!(!table.render(Style::PLAIN, None).contains('…'));
  }

  #[tokio::test]
  async fn dry_run_with_local_file_makes_only_read_requests() {
    let s = MockServer::start().await;
    Mock::given(method("GET"))
      .and(path("/api/activities/1"))
      .respond_with(ResponseTemplate::new(200).set_body_json(
        json!({"id":1,"course_id":7,"type":"homework","is_closed":false,"data":{"mode":"normal"}}),
      ))
      .expect(1)
      .mount(&s)
      .await;
    Mock::given(method("GET"))
      .and(path("/api/courses/7/homework-activities"))
      .respond_with(ResponseTemplate::new(200).set_body_json(
        json!({"homework_activities":[{"id":1,"deadline":"2026-12-01T00:00:00Z"}],"total":1}),
      ))
      .expect(1)
      .mount(&s)
      .await;
    let c = LmsClient::for_test(s.uri().parse().unwrap(), 42).unwrap();
    let d = tempfile::tempdir().unwrap();
    let file = d.path().join("answer.txt");
    std::fs::write(&file, "answer").unwrap();
    let cmd = AssignmentCommand::Submit {
      activity_id: 1,
      files: vec![file],
      upload_ids: vec![],
      comment: None,
      comment_file: None,
      dry_run: true,
      yes: true,
    };
    assignments(&c, &cmd, true, View::PLAIN).await.unwrap();
    assert!(
      s.received_requests()
        .await
        .unwrap()
        .iter()
        .all(|r| r.method == reqwest::Method::GET)
    );
  }

  #[tokio::test]
  async fn bad_local_file_is_rejected_before_any_http_request() {
    let s = MockServer::start().await;
    let c = LmsClient::for_test(s.uri().parse().unwrap(), 42).unwrap();
    let d = tempfile::tempdir().unwrap();
    let cmd = AssignmentCommand::Submit {
      activity_id: 1,
      files: vec![d.path().join("nonexistent")],
      upload_ids: vec![],
      comment: None,
      comment_file: None,
      dry_run: false,
      yes: true,
    };
    assert!(assignments(&c, &cmd, true, View::PLAIN).await.is_err());
    assert!(s.received_requests().await.unwrap().is_empty());
  }
}
