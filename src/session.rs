use anyhow::{Context, Result, bail};
use directories::ProjectDirs;
use reqwest::cookie::{CookieStore, Jar};
use serde::{Deserialize, Serialize};
use std::{
  fs,
  io::Write,
  path::{Path, PathBuf},
};
use url::Url;

pub const LMS: &str = "https://lms.xjtu.edu.cn/";

/// Only LMS cookies are persisted, never CAS cookies or the password.
#[derive(Serialize, Deserialize, PartialEq, Eq)]
pub struct Session {
  pub version: u8,
  pub cookie: String,
  pub user_id: u64,
}

pub fn default_path() -> Result<PathBuf> {
  Ok(
    ProjectDirs::from("cn", "xjtu", "xjtulms")
      .context("无法确定配置目录，请使用 --session-file")?
      .config_dir()
      .join("session.json"),
  )
}

impl Session {
  pub fn load(path: &Path) -> Result<Self> {
    let s: Self = serde_json::from_slice(
      &fs::read(path).context("未登录或无法读取会话；请先运行 xjtulms login")?,
    )
    .context("会话文件格式错误，请重新登录")?;
    anyhow::ensure!(s.version == 1, "不支持的会话版本，请重新登录");
    anyhow::ensure!(!s.cookie.trim().is_empty(), "会话为空，请重新登录");
    Ok(s)
  }

  pub fn from_jar(jar: &Jar, base: &Url, user_id: u64) -> Result<Self> {
    let header = jar.cookies(base).context("未获取 LMS 会话 Cookie")?;
    Ok(Self {
      version: 1,
      cookie: header.to_str()?.to_owned(),
      user_id,
    })
  }

  pub fn restore(&self, jar: &Jar, base: &Url) -> Result<()> {
    anyhow::ensure!(!self.cookie.contains(['\r', '\n']), "非法 Cookie");
    for pair in self
      .cookie
      .split(';')
      .map(str::trim)
      .filter(|s| !s.is_empty())
    {
      anyhow::ensure!(pair.contains('='), "非法 Cookie 格式");
      jar.add_cookie_str(&format!("{pair}; Path=/; HttpOnly; Secure"), base);
    }
    Ok(())
  }

  pub fn save(&self, path: &Path) -> Result<()> {
    let parent = path
      .parent()
      .filter(|p| !p.as_os_str().is_empty())
      .unwrap_or(Path::new("."));
    if !parent.exists() {
      fs::create_dir_all(parent)?;
      #[cfg(unix)]
      {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
      }
    }
    // A private temporary file followed by an atomic rename avoids partial writes.
    let mut f = tempfile::NamedTempFile::new_in(parent)?;
    #[cfg(unix)]
    {
      use std::os::unix::fs::PermissionsExt;
      f.as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    serde_json::to_writer(&mut f, self)?;
    f.write_all(b"\n")?;
    f.as_file().sync_all()?;
    f.persist(path)
      .map_err(|e| e.error)
      .context("保存会话失败")?;
    Ok(())
  }
}

pub fn cookie_from_file(path: &Path) -> Result<String> {
  let text = fs::read_to_string(path)?;
  if text.contains('\t') {
    let mut pairs = Vec::new();
    let now = chrono::Utc::now().timestamp();
    for line in text.lines() {
      let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
      if line.starts_with('#') {
        continue;
      }
      let parts: Vec<_> = line.split('\t').collect();
      if parts.len() == 7
        && parts[0].trim_start_matches('.') == "lms.xjtu.edu.cn"
        && parts[2] == "/"
      {
        let expiry: i64 = parts[4].parse().context("Cookie 有效期格式错误")?;
        if expiry == 0 || expiry > now {
          pairs.push(format!("{}={}", parts[5], parts[6]));
        }
      }
    }
    if pairs.is_empty() {
      bail!("未找到有效的 lms.xjtu.edu.cn Cookie");
    }
    Ok(pairs.join("; "))
  } else {
    let raw = text.trim();
    let raw = raw
      .strip_prefix("Cookie:")
      .or_else(|| raw.strip_prefix("cookie:"))
      .unwrap_or(raw)
      .trim();
    anyhow::ensure!(
      !raw.is_empty() && !raw.contains(['\r', '\n']),
      "Cookie 文件应只有一行 Cookie 请求头"
    );
    Ok(raw.to_owned())
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  #[test]
  fn session_is_private_and_atomic() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("config/session.json");
    let s = Session {
      version: 1,
      cookie: "session=test".into(),
      user_id: 2,
    };
    s.save(&p).unwrap();
    s.save(&p).unwrap();
    assert_eq!(Session::load(&p).unwrap().user_id, 2);
    #[cfg(unix)]
    {
      use std::os::unix::fs::PermissionsExt;
      assert_eq!(
        fs::metadata(&p).unwrap().permissions().mode() & 0o777,
        0o600
      );
    }
  }
  #[test]
  fn cookies_are_lms_only() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("cookies");
    fs::write(&p, "# Netscape\nlogin.xjtu.edu.cn\tFALSE\t/\tTRUE\t0\tcas\tsecret\n#HttpOnly_lms.xjtu.edu.cn\tFALSE\t/\tTRUE\t0\tsession\tgood\n").unwrap();
    assert_eq!(cookie_from_file(&p).unwrap(), "session=good");
  }
}
