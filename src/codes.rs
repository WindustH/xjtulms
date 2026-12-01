//! Typed row references for the most recently displayed lists in a REPL session.
use std::{
  str::FromStr,
  sync::{Arc, Mutex},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
  Course,
  Homework,
  Material,
  Recording,
  Quiz,
}

impl Kind {
  const ALL: [Self; 5] = [
    Self::Course,
    Self::Homework,
    Self::Material,
    Self::Recording,
    Self::Quiz,
  ];

  fn index(self) -> usize {
    self as usize
  }

  /// What the IDs of this kind are called.
  pub fn label(self) -> &'static str {
    match self {
      Self::Course => "课程 ID",
      Self::Homework => "作业 ID",
      Self::Material => "文件 ID",
      Self::Recording => "录像 ID",
      Self::Quiz => "测验 ID",
    }
  }

  /// The REPL command whose list the numbers come from.
  pub fn query(self) -> &'static str {
    match self {
      Self::Course => "c",
      Self::Homework => "hw",
      Self::Material => "m",
      Self::Recording => "v",
      Self::Quiz => "quiz",
    }
  }

  pub fn prefix(self) -> char {
    match self {
      Self::Course => 'c',
      Self::Homework => 'h',
      Self::Material => 'm',
      Self::Recording => 'v',
      Self::Quiz => 't',
    }
  }

  pub fn hint(self) -> String {
    format!(
      "{}操作码：{}0、{}1…；每次显示同类列表后重新编号",
      self.label(),
      self.prefix(),
      self.prefix()
    )
  }
}

/// A numeric LMS ID, with type information when it came from a displayed row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
  pub id: u64,
  pub kind: Option<Kind>,
}

impl FromStr for Selection {
  type Err = String;
  fn from_str(value: &str) -> Result<Self, String> {
    parse(value, None)
  }
}

/// Plain digits always mean a real ID. Only prefixed row numbers need session state.
pub fn parse(value: &str, codes: Option<&Shared>) -> Result<Selection, String> {
  let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
  if digits(value) {
    return value
      .parse::<u64>()
      .map(|id| Selection { id, kind: None })
      .map_err(|_| format!("ID 超出范围：{value}"));
  }
  let kind = Kind::ALL
    .into_iter()
    .find(|k| value.starts_with(k.prefix()))
    .filter(|_| digits(&value[1..]))
    .ok_or_else(|| format!("请输入数字 ID 或操作码，如 c0、h0、m0、v0、t0：{value}"))?;
  let codes =
    codes.ok_or_else(|| format!("操作码 {value} 只能在 REPL 内使用，单条命令请传真实 ID"))?;
  let index = value[1..]
    .parse::<usize>()
    .map_err(|_| format!("操作码超出范围：{value}"))?;
  let lists = lock(codes);
  let id = lists.lists[kind.index()]
    .get(index)
    .copied()
    .ok_or_else(|| {
      format!(
        "操作码 {value} 没有对应的{}，请查看最近的 {} 列表",
        kind.label(),
        kind.query()
      )
    })?;
  Ok(Selection {
    id,
    kind: Some(kind),
  })
}

/// The ID lists of all kinds, in the order the last query showed them.
#[derive(Debug, Default)]
pub struct Codes {
  lists: [Vec<u64>; 5],
  fresh: [bool; 5],
  material_course: Option<u64>,
  session: Option<(std::path::PathBuf, u64)>,
}

impl Codes {
  /// IDs must never carry from one account's lists into another account's commands.
  pub fn enter_session(&mut self, path: &std::path::Path, user: u64) -> bool {
    if self
      .session
      .as_ref()
      .is_some_and(|(p, u)| p == path && *u == user)
    {
      return false;
    }
    let changed = self.session.is_some();
    *self = Self {
      session: Some((path.to_owned(), user)),
      ..Self::default()
    };
    changed
  }

  /// Replaces the list of a kind with what a query has just shown.
  pub fn set(&mut self, kind: Kind, ids: Vec<u64>) {
    self.lists[kind.index()] = ids;
    self.fresh[kind.index()] = true;
  }

  pub fn set_materials(&mut self, course: u64, ids: Vec<u64>) {
    self.set(Kind::Material, ids);
    self.material_course = Some(course);
  }

  pub fn material_course(&self, id: u64) -> Option<u64> {
    self
      .material_course
      .filter(|_| self.contains(Kind::Material, id))
  }

  pub fn contains(&self, kind: Kind, id: u64) -> bool {
    self.lists[kind.index()].contains(&id)
  }

  /// The kinds whose list the last command replaced (each reported once).
  pub fn take_fresh(&mut self) -> Vec<Kind> {
    Kind::ALL
      .into_iter()
      .filter(|kind| std::mem::take(&mut self.fresh[kind.index()]))
      .collect()
  }
}

pub type Shared = Arc<Mutex<Codes>>;

/// Locks the shared codes; a poisoned lock still holds usable data.
pub fn lock(codes: &Shared) -> std::sync::MutexGuard<'_, Codes> {
  codes
    .lock()
    .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn prefixed_rows_and_numeric_ids_are_distinct() {
    let codes = Shared::default();
    lock(&codes).set(Kind::Course, vec![7]);
    lock(&codes).set(Kind::Homework, vec![19; 1002]);
    assert_eq!(parse("c0", Some(&codes)).unwrap().id, 7);
    assert_eq!(parse("h1001", Some(&codes)).unwrap().id, 19);
    assert_eq!(
      parse("1", Some(&codes)).unwrap(),
      Selection { id: 1, kind: None }
    );
    for value in ["c1", "h-1", "c", "m0", "v1", "12x", "课"] {
      assert!(parse(value, Some(&codes)).is_err(), "{value}");
    }
    assert!(parse("c0", None).is_err());
  }
}
