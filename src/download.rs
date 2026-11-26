use crate::api::{send, validate_url};
use anyhow::{Context, Result, ensure};
use futures_util::StreamExt;
use indicatif::{ProgressBar, ProgressStyle};
use reqwest::{Client, header};
use serde::Serialize;
use std::path::{Path, PathBuf};
use tokio::io::AsyncWriteExt;
use url::Url;

#[derive(Serialize)]
pub struct Downloaded {
  pub path: PathBuf,
  pub bytes: u64,
}

/// The caller chooses the destination directory. Remote names never supply directories.
pub fn safe_filename(name: &str) -> String {
  let cleaned: String = name
    .chars()
    .map(|c| {
      if c.is_control() || "/\\:*?\"<>|".contains(c) {
        '_'
      } else {
        c
      }
    })
    .collect();
  let cleaned = cleaned.trim_matches([' ', '.']);
  let (stem, ext) = match cleaned.rsplit_once('.') {
    Some((stem, ext))
      if !stem.is_empty()
        && !ext.is_empty()
        && ext.len() <= 16
        && ext.chars().all(|c| c.is_ascii_alphanumeric()) =>
    {
      (stem, format!(".{ext}"))
    }
    _ => (cleaned, String::new()),
  };
  let mut out = String::new();
  for c in stem.chars() {
    if out.len() + c.len_utf8() > 180 - ext.len() {
      break;
    }
    out.push(c);
  }
  out.push_str(&ext);
  if out.is_empty() {
    out = "file".into();
  }
  let stem = out.split('.').next().unwrap_or("").to_ascii_uppercase();
  if matches!(
    stem.as_str(),
    "CON"
      | "PRN"
      | "AUX"
      | "NUL"
      | "COM1"
      | "COM2"
      | "COM3"
      | "COM4"
      | "COM5"
      | "COM6"
      | "COM7"
      | "COM8"
      | "COM9"
      | "LPT1"
      | "LPT2"
      | "LPT3"
      | "LPT4"
      | "LPT5"
      | "LPT6"
      | "LPT7"
      | "LPT8"
      | "LPT9"
  ) {
    out.insert(0, '_');
  }
  out
}

pub async fn download(
  http: &Client,
  url: Url,
  target: &Path,
  overwrite: bool,
  quiet: bool,
) -> Result<Downloaded> {
  validate_url(&url)?;
  ensure!(
    overwrite || !target.try_exists()?,
    "文件已存在：{}；使用 --overwrite 才会覆盖",
    target.display()
  );
  let parent = target
    .parent()
    .filter(|p| !p.as_os_str().is_empty())
    .unwrap_or(Path::new("."));
  tokio::fs::create_dir_all(parent).await?;
  // Do not impose a total timeout on multi-GB recordings; the client has a read-idle timeout.
  let response = send(http.get(url).header(header::ACCEPT_ENCODING, "identity")).await?;
  ensure!(
    response.status() == reqwest::StatusCode::OK,
    "下载失败：HTTP {}（请重新获取下载地址或登录）",
    response.status()
  );
  let ct = response
    .headers()
    .get(header::CONTENT_TYPE)
    .and_then(|v| v.to_str().ok())
    .unwrap_or("");
  let attachment = response
    .headers()
    .get(header::CONTENT_DISPOSITION)
    .and_then(|v| v.to_str().ok())
    .is_some_and(|s| s.starts_with("attachment"));
  ensure!(
    !ct.contains("text/html") || attachment,
    "下载返回 HTML 登录/错误页面，拒绝保存为课件或录像"
  );
  ensure!(
    !ct.contains("application/json")
      || attachment
      || target.extension().is_some_and(|e| e == "json"),
    "下载返回 JSON 而非文件，拒绝保存为课件或录像"
  );
  let total = response.content_length();
  let temp = tempfile::Builder::new()
    .prefix(".xjtulms-")
    .suffix(".part")
    .tempfile_in(parent)?;
  let mut file = tokio::fs::File::from_std(temp.reopen()?);
  let pb = if quiet {
    ProgressBar::hidden()
  } else {
    total
      .map(ProgressBar::new)
      .unwrap_or_else(ProgressBar::new_spinner)
  };
  pb.set_style(ProgressStyle::with_template(
    "{spinner:.green} {bytes}/{total_bytes} {bytes_per_sec} {elapsed_precise}",
  )?);
  let mut stream = response.bytes_stream();
  let mut bytes = 0u64;
  while let Some(chunk) = stream.next().await {
    let chunk = chunk
      .map_err(|e| e.without_url())
      .context("下载连接中断；未完成的临时文件会自动清理")?;
    file.write_all(&chunk).await?;
    bytes += chunk.len() as u64;
    pb.set_position(bytes);
  }
  ensure!(bytes > 0, "下载得到空文件，未保存");
  ensure!(total.is_none_or(|n| n == bytes), "文件长度不匹配，未保存");
  file.flush().await?;
  file.sync_all().await?;
  drop(file);
  if overwrite {
    temp.persist(target).map_err(|e| e.error)?;
  } else {
    temp
      .persist_noclobber(target)
      .map_err(|e| e.error)
      .context("目标文件已存在，未覆盖")?;
  }
  pb.finish_and_clear();
  Ok(Downloaded {
    path: target.to_owned(),
    bytes,
  })
}

#[cfg(test)]
mod tests {
  use super::*;
  #[test]
  fn untrusted_names_cannot_escape_destination() {
    for s in [
      "../../a.pdf",
      "/etc/passwd",
      "..\\..\\a.mp4",
      "\0\x1b",
      "CON",
      ".",
      "..",
      "foo/bar",
    ] {
      let n = safe_filename(s);
      assert!(!n.contains(['/', '\\']));
      assert_ne!(n, "..");
      assert!(!n.is_empty());
      assert!(!n.chars().any(char::is_control));
    }
    assert!(safe_filename(&"课".repeat(100)).len() <= 180);
    assert_eq!(safe_filename("第一讲.pdf"), "第一讲.pdf");
    assert!(safe_filename(&format!("{}.pdf", "课".repeat(100))).ends_with(".pdf"));
    assert_eq!(safe_filename("CON.pdf"), "_CON.pdf");
  }
}
