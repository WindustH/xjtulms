//! Short numbers that stand for the IDs of the last list shown in the REPL.
//!
//! Every query (`c`, `hw`, `m`, `v`) numbers its rows 0, 1, 2, … and replaces the list of its
//! kind. A later command takes such a number in place of the long ID. Course, homework,
//! material and recording IDs have separate lists, so one number means different things
//! depending on the command.
use std::sync::{Arc, Mutex};

/// Numbers below this are operation codes; real IDs have far more digits.
const CODE_LIMIT: u64 = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
  Course,
  Homework,
  Material,
  Recording,
}

impl Kind {
  const ALL: [Self; 4] = [
    Self::Course,
    Self::Homework,
    Self::Material,
    Self::Recording,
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
    }
  }

  /// The REPL command whose list the numbers come from.
  pub fn query(self) -> &'static str {
    match self {
      Self::Course => "c",
      Self::Homework => "hw",
      Self::Material => "m",
      Self::Recording => "v",
    }
  }

  /// The REPL commands that take the number in place of the ID.
  fn used_by(self) -> &'static str {
    match self {
      Self::Course => "hw、m、v",
      Self::Homework => "show、his、send",
      Self::Material => "md --id",
      Self::Recording => "vs、vd",
    }
  }

  /// The numbers of the last list can be used now: three parts joined by `；`, so that a
  /// narrow terminal can show one part per line.
  pub fn hint(self) -> String {
    format!(
      "操作码代替最近一次 {} 列出的{}；每次查询后重新编号；{} 后可直接写操作码",
      self.query(),
      self.label(),
      self.used_by()
    )
  }
}

/// The ID lists of the four kinds, in the order the last query showed them.
#[derive(Debug, Default)]
pub struct Codes {
  lists: [Vec<u64>; 4],
  fresh: [bool; 4],
}

impl Codes {
  /// Replaces the list of a kind with what a query has just shown.
  pub fn set(&mut self, kind: Kind, ids: Vec<u64>) {
    self.lists[kind.index()] = ids;
    self.fresh[kind.index()] = true;
  }

  /// The ID an argument stands for. A number that is not a code (a real ID) is returned as is.
  pub fn resolve(&self, kind: Kind, argument: u64) -> Result<u64, String> {
    if argument >= CODE_LIMIT {
      return Ok(argument);
    }
    let ids = &self.lists[kind.index()];
    match ids.get(argument as usize) {
      Some(id) => Ok(*id),
      None if ids.is_empty() => Err(format!(
        "操作码 {argument} 还没有对应的{}：先运行 {}",
        kind.label(),
        kind.query()
      )),
      None => Err(format!(
        "操作码 {argument} 超出范围：最近一次 {} 共列出 {} 项（0–{}）",
        kind.query(),
        ids.len(),
        ids.len() - 1
      )),
    }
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
  fn a_code_is_the_row_number_of_the_last_list_of_its_kind() {
    let mut codes = Codes::default();
    codes.set(Kind::Homework, vec![1825034, 1748777]);
    codes.set(Kind::Course, vec![33608, 33599, 33614]);
    // The same number means a different ID for another kind.
    assert_eq!(codes.resolve(Kind::Homework, 1), Ok(1748777));
    assert_eq!(codes.resolve(Kind::Course, 1), Ok(33599));
    // A real ID (far more digits) is never taken for a code.
    assert_eq!(codes.resolve(Kind::Homework, 1789493), Ok(1789493));
    // Out of range, or never listed: a message that says where the numbers come from.
    assert_eq!(
      codes.resolve(Kind::Homework, 2),
      Err("操作码 2 超出范围：最近一次 hw 共列出 2 项（0–1）".to_owned())
    );
    assert_eq!(
      codes.resolve(Kind::Recording, 0),
      Err("操作码 0 还没有对应的录像 ID：先运行 v".to_owned())
    );
    // A new query replaces the list, and an empty one leaves no codes.
    codes.set(Kind::Homework, vec![1824422]);
    assert_eq!(codes.resolve(Kind::Homework, 0), Ok(1824422));
    assert!(codes.resolve(Kind::Homework, 1).is_err());
    codes.set(Kind::Homework, vec![]);
    assert!(codes.resolve(Kind::Homework, 0).is_err());
  }

  #[test]
  fn each_new_list_is_reported_once() {
    let mut codes = Codes::default();
    assert!(codes.take_fresh().is_empty());
    codes.set(Kind::Course, vec![1]);
    codes.set(Kind::Course, vec![1, 2]);
    codes.set(Kind::Material, vec![9]);
    assert_eq!(codes.take_fresh(), vec![Kind::Course, Kind::Material]);
    assert!(codes.take_fresh().is_empty());
    assert!(Kind::Homework.hint().contains("show、his、send"));
  }
}
