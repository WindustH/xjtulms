use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Material {
  pub id: u64,
  pub name: String,
  pub size: u64,
  pub activity_id: u64,
  pub activity_title: String,
  pub allow_download: Option<bool>,
}

pub fn semester_id(course: &Value) -> Option<u64> {
  course["semester"]["id"]
    .as_u64()
    .or_else(|| course["semester_id"].as_u64())
}

pub fn semester_label(course: &Value) -> String {
  let term = &course["semester"];
  let year = course["academic_year"]["name"].as_str().unwrap_or("");
  let name = ["name", "real_name", "code"]
    .iter()
    .find_map(|key| term[*key].as_str().filter(|s| !s.is_empty()))
    .map(str::to_owned)
    .or_else(|| semester_id(course).map(|id| format!("ID {id}")))
    .unwrap_or_else(|| "未知学期".into());
  if year.is_empty() || name.contains(year) {
    name
  } else {
    format!("{year} · {name}")
  }
}

/// The LMS supplies date-only course boundaries; both dates are inclusive in Beijing.
/// Null boundaries impose no extra restriction once term membership is confirmed.
pub fn course_running(course: &Value, today: chrono::NaiveDate) -> anyhow::Result<bool> {
  if course["is_closed"] == true
    || course["is_started"] == false
    || course["is_in_progress"] == false
    || course["course_attributes"]["published"] == false
  {
    return Ok(false);
  }
  for (key, start) in [("start_date", true), ("end_date", false)] {
    let value = &course[key];
    if value.is_null() || value.as_str() == Some("") {
      continue;
    }
    let date = value
      .as_str()
      .and_then(|v| chrono::NaiveDate::parse_from_str(v, "%Y-%m-%d").ok())
      .ok_or_else(|| {
        anyhow::anyhow!(
          "课程 {} 的 {key} 格式无法识别；可用 --all 查看",
          course["id"]
        )
      })?;
    if (start && today < date) || (!start && today > date) {
      return Ok(false);
    }
  }
  Ok(true)
}

pub fn materials(activities: &[Value]) -> Vec<Material> {
  let mut seen = HashSet::new();
  let mut out = Vec::new();
  for a in activities {
    if a["type"] != "material" {
      continue;
    }
    if let Some(uploads) = a["uploads"].as_array() {
      for u in uploads {
        if let Some(id) = u["id"].as_u64().filter(|id| seen.insert(*id)) {
          out.push(Material {
            id,
            name: text(u, "name"),
            size: u["size"].as_u64().unwrap_or(0),
            activity_id: a["id"].as_u64().unwrap_or(0),
            activity_title: text(a, "title"),
            allow_download: u["allow_download"].as_bool(),
          });
        }
      }
    }
  }
  out
}

/// `end_time` may differ from the actual due date (e.g. make-up settings).
pub fn deadline(a: &Value) -> &Value {
  a.get("deadline")
    .filter(|v| v.as_str().is_some_and(|s| !s.is_empty()))
    .unwrap_or(&a["end_time"])
}

pub fn text(v: &Value, key: &str) -> String {
  match &v[key] {
    Value::String(s) => s.to_owned(),
    Value::Null => "-".into(),
    x => x.to_string(),
  }
}

/// Server timestamps are UTC. Human output always uses Beijing time.
pub fn beijing_time(v: &Value) -> String {
  v.as_str()
    .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
    .map(|d| {
      d.with_timezone(&chrono::FixedOffset::east_opt(8 * 3600).unwrap())
        .format("%Y-%m-%d %H:%M:%S +08:00")
        .to_string()
    })
    .unwrap_or_else(|| v.as_str().unwrap_or("-").to_owned())
}

pub fn plain_html(s: &str) -> String {
  let fragment = scraper::Html::parse_fragment(s);
  fragment
    .root_element()
    .text()
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join("\n")
}

/// Strip terminal controls from untrusted server titles and file names.
pub fn terminal_text(s: &str) -> String {
  s.chars()
    .map(|c| if c.is_control() { ' ' } else { c })
    .collect()
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;
  #[test]
  fn materials_are_deduplicated_and_not_homework_uploads() {
    let a = vec![
      json!({"id":1,"title":"课件","type":"material","uploads":[{"id":9,"name":"a.pdf"},{"id":9,"name":"a.pdf"}]}),
      json!({"type":"homework","uploads":[{"id":8}]}),
    ];
    assert_eq!(materials(&a).len(), 1);
    assert_eq!(materials(&a)[0].id, 9);
  }
  #[test]
  fn dates_and_html() {
    assert_eq!(
      beijing_time(&json!("2026-01-01T16:00:00Z")),
      "2026-01-02 00:00:00 +08:00"
    );
    assert_eq!(plain_html("<div>A &amp; B</div><div>C</div>"), "A & B\nC");
    assert!(!terminal_text("\x1b[31m\n").contains('\x1b'));
  }
}
