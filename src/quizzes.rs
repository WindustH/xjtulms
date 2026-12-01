use super::*;

#[derive(Subcommand)]
pub(super) enum QuizCommand {
  /// 列出本学期进行中课程的全部测验（含已结束）；也可指定课程 ID 或 c0
  List {
    course_id: Option<u64>,
    /// 包含历史课程
    #[arg(long, conflicts_with = "course_id")]
    all: bool,
  },
  /// 按课程 ID 和测验 ID 查阅测验安排，不进入试卷
  Show { course_id: u64, quiz_id: u64 },
}

fn state(a: &Value) -> &'static str {
  if a["is_closed"] == true {
    "已结束"
  } else if a["is_in_progress"] == true {
    "进行中"
  } else if a["is_started"] == false {
    "未开始"
  } else {
    "未知"
  }
}

pub(super) async fn run(
  client: &LmsClient,
  cmd: &QuizCommand,
  codes: &codes::Shared,
  as_json: bool,
  view: View,
) -> Result<()> {
  match cmd {
    QuizCommand::List { course_id, all } => {
      let mut list = match course_id {
        Some(c) => client.quizzes(*c).await?,
        None => client.scoped_quizzes(*all).await?,
      };
      if let Some(c) = course_id {
        for a in &mut list {
          a.as_object_mut()
            .context("测验条目不是对象")?
            .insert("course_id".into(), json!(c));
        }
      }
      remember(codes, Kind::Quiz, ids_of(&list)?);
      if as_json {
        return json_output(&list);
      }
      let heads = [
        "课程",
        "测验 ID",
        "标题",
        "状态",
        "截止（北京时间）",
        "提交次数",
      ];
      let mut table = Table::new(&[
        Column::flex(heads[0]).tone(Tone::Blue),
        Column::left(heads[1]).tone(Tone::Cyan),
        Column::flex(heads[2]),
        Column::left(heads[3]),
        Column::left(heads[4]).tone(Tone::Magenta),
        Column::right(heads[5]),
      ]);
      if !view.aligned {
        println!("{}", heads.join("\t"));
      }
      for a in &list {
        let fields = [
          a["course_name"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| text(a, "course_id")),
          text(a, "id"),
          text(a, "title"),
          state(a).into(),
          model::beijing_time(&a["end_time"]),
          text(a, "submission_count"),
        ]
        .map(|s| terminal_text(&s));
        if view.aligned {
          table.push(fields.into_iter().map(Cell::new).collect());
        } else {
          println!("{}", fields.join("\t"));
        }
      }
      if view.aligned {
        print_list(table, Kind::Quiz, view, "没有可见的课堂测验。");
      }
    }
    QuizCommand::Show { course_id, quiz_id } => {
      let a = client
        .quizzes(*course_id)
        .await?
        .into_iter()
        .find(|a| a["id"].as_u64() == Some(*quiz_id))
        .context("此课程的可见测验中没有该 ID")?;
      if as_json {
        return json_output(&a);
      }
      for (label, val) in [
        ("标题", text(&a, "title")),
        ("测验 ID", quiz_id.to_string()),
        ("课程 ID", course_id.to_string()),
        ("状态", state(&a).into()),
        ("开始（北京时间）", model::beijing_time(&a["start_time"])),
        ("截止（北京时间）", model::beijing_time(&a["end_time"])),
        ("题数", text(&a, "subjects_count")),
        ("提交次数", text(&a, "submission_count")),
      ] {
        println!("{label}：{}", terminal_text(&val));
      }
    }
  }
  Ok(())
}
