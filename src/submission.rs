use anyhow::{Result, ensure};
use serde::Serialize;
use serde_json::Value;

/// Matches the payload used by the LMS homework submit dialog.
#[derive(Debug, Serialize)]
pub struct Submission {
  pub comment: String,
  pub uploads: Vec<u64>,
  pub slides: Vec<u64>,
  pub is_draft: bool,
  pub mode: String,
  pub other_resources: Vec<Value>,
  pub uploads_in_rich_text: Vec<Value>,
}

impl Submission {
  pub fn new(comment: String, mut uploads: Vec<u64>) -> Self {
    uploads.sort_unstable();
    uploads.dedup();
    Self {
      comment: comment.trim().to_owned(),
      uploads,
      slides: vec![],
      is_draft: false,
      mode: "normal".into(),
      other_resources: vec![],
      uploads_in_rich_text: vec![],
    }
  }
  pub fn validate(&self) -> Result<()> {
    ensure!(
      !self.comment.trim().is_empty() || !self.uploads.is_empty(),
      "不能提交空作业"
    );
    ensure!(self.uploads.iter().all(|x| *x > 0), "附件 ID 必须大于 0");
    ensure!(
      self.mode == "normal" && !self.is_draft,
      "目前只支持普通作业正式提交，不支持草稿/多选题作业"
    );
    Ok(())
  }
}

/// Conservative preflight: uncommon workflows stay in the browser.
pub fn check_assignment(a: &Value) -> Result<()> {
  ensure!(a["type"] == "homework", "该活动不是作业");
  ensure!(
    a["submit_by_group"] != true,
    "小组作业会影响组员，请在网页端提交"
  );
  ensure!(
    a["data"]["mode"].as_str().unwrap_or("normal") == "normal",
    "暂不支持多选/特殊作业，请在网页端提交"
  );
  ensure!(
    a["published"] != false && a["is_started"] != false,
    "作业未发布或尚未开始"
  );
  ensure!(
    a["is_closed"] != true,
    "作业已截止；补交/重交等特殊流程请在网页端处理"
  );
  ensure!(
    a["data"]["homework_type"]
      .as_str()
      .is_none_or(|t| t == "file_upload"),
    "只支持附件/文字作业，在线测验请在网页完成"
  );
  // null/zero limits and non_submit_times=true mean unlimited submissions.
  let limit = a["data"]["submit_times"]
    .as_u64()
    .or_else(|| a["submit_times"].as_u64());
  if let Some(limit) = limit.filter(|x| *x > 0 && !a["non_submit_times"].as_bool().unwrap_or(false))
  {
    ensure!(
      a["user_submit_count"].as_u64().unwrap_or(0) < limit,
      "已达到作业提交次数限制"
    );
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;
  #[test]
  fn exact_payload_and_deduplication() {
    let p = Submission::new(" answer ".into(), vec![2, 1, 2]);
    p.validate().unwrap();
    assert_eq!(
      serde_json::to_value(p).unwrap(),
      json!({"comment":"answer","uploads":[1,2],"slides":[],"is_draft":false,"mode":"normal","other_resources":[],"uploads_in_rich_text":[]})
    );
    assert!(Submission::new(" ".into(), vec![]).validate().is_err());
  }
  #[test]
  fn rejects_unsafe_workflows() {
    assert!(check_assignment(&json!({"type":"homework","submit_by_group":true})).is_err());
    assert!(check_assignment(&json!({"type":"homework","is_closed":true})).is_err());
    assert!(check_assignment(&json!({"type":"homework","data":{"mode":"multiple"}})).is_err());
    assert!(
      check_assignment(&json!({"type":"homework","submit_times":1,"user_submit_count":1})).is_err()
    );
    assert!(check_assignment(&json!({"type":"homework","is_started":true})).is_ok());
  }
}
