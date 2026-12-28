// Copyright 2026 the Denext authors. MIT license.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::process::ExitCode;

const SECTION_NAME: &str = "denortpins";
const PAYLOAD_HEADER: &str = "denext-denort-pins-v1";

fn normalize_pin_list(label: &str, list: &str) -> Result<String, String> {
  let mut entries = BTreeMap::<String, String>::new();
  for entry in list.split(',').map(str::trim).filter(|e| !e.is_empty()) {
    let Some((target, hash)) = entry.split_once('=') else {
      return Err(format!(
        "{label}: malformed entry '{entry}' (want <target>=<sha256>)"
      ));
    };
    let (target, hash) = (target.trim(), hash.trim().to_ascii_lowercase());
    if target.is_empty()
      || hash.len() != 64
      || !hash.bytes().all(|b| b.is_ascii_hexdigit())
    {
      return Err(format!(
        "{label}: malformed entry '{entry}' (want <target>=<sha256>)"
      ));
    }
    if let Some(prev) = entries.insert(target.to_string(), hash.clone())
      && prev != hash
    {
      return Err(format!(
        "{label}: two entries for {target} disagree ({prev} and {hash})"
      ));
    }
  }
  if entries.is_empty() {
    return Err(format!("{label}: empty pin list"));
  }
  Ok(
    entries
      .into_iter()
      .map(|(target, hash)| format!("{target}={hash}"))
      .collect::<Vec<_>>()
      .join(","),
  )
}

fn format_payload(full: &str, slim: Option<&str>) -> Result<Vec<u8>, String> {
  let full = normalize_pin_list("full", full)?;
  let mut out = format!("{PAYLOAD_HEADER}\nfull={full}\n");
  if let Some(slim) = slim {
    let slim = normalize_pin_list("slim", slim)?;
    out.push_str(&format!("slim={slim}\n"));
  }
  Ok(out.into_bytes())
}

fn stamp_binary_bytes(
  original: Vec<u8>,
  payload: Vec<u8>,
) -> Result<Vec<u8>, String> {
  let mut out = Vec::with_capacity(original.len() + payload.len() + 4096);
  if libsui::utils::is_elf(&original) {
    libsui::Elf::new(&original)
      .append(SECTION_NAME, &payload, &mut out)
      .map_err(|e| format!("ELF stamp failed: {e}"))?;
  } else if libsui::utils::is_pe(&original) {
    libsui::PortableExecutable::from(&original)
      .map_err(|e| format!("PE parse failed: {e}"))?
      .write_resource(SECTION_NAME, payload)
      .map_err(|e| format!("PE write_resource failed: {e}"))?
      .build(&mut out)
      .map_err(|e| format!("PE build failed: {e}"))?;
  } else if libsui::utils::is_macho(&original) {
    libsui::Macho::from(original)
      .map_err(|e| format!("Mach-O parse failed: {e}"))?
      .write_section(SECTION_NAME, payload)
      .map_err(|e| format!("Mach-O write_section failed: {e}"))?
      .build_and_sign(&mut out)
      .map_err(|e| format!("Mach-O build_and_sign failed: {e}"))?;
  } else {
    return Err(
      "unsupported executable format (expected ELF, PE, or Mach-O)".to_string(),
    );
  }
  Ok(out)
}

fn verify_binary_bytes(bytes: &[u8], expected: &[u8]) -> Result<(), String> {
  if !(libsui::utils::is_elf(bytes)
    || libsui::utils::is_pe(bytes)
    || libsui::utils::is_macho(bytes))
  {
    return Err("binary is not a valid ELF, PE, or Mach-O executable".into());
  }
  let matches = bytes
    .windows(expected.len())
    .filter(|w| *w == expected)
    .count();
  if matches == 0 {
    return Err(format!(
      "binary does not contain the expected {SECTION_NAME} payload"
    ));
  }
  if matches > 1 {
    return Err(format!(
      "binary contains {matches} copies of the {SECTION_NAME} payload (expected 1)"
    ));
  }
  Ok(())
}

fn write_atomic(
  src_for_perms: &Path,
  dest: &Path,
  bytes: &[u8],
) -> Result<(), String> {
  let perms = fs::metadata(src_for_perms)
    .map_err(|e| format!("stat {}: {e}", src_for_perms.display()))?
    .permissions();
  let parent = dest.parent().unwrap_or_else(|| Path::new("."));
  let file_name = dest
    .file_name()
    .and_then(|n| n.to_str())
    .unwrap_or("stamped");
  let tmp = parent.join(format!(
    ".{file_name}.denort-pins-tmp.{}",
    std::process::id()
  ));
  {
    let mut f = fs::File::create(&tmp)
      .map_err(|e| format!("create {}: {e}", tmp.display()))?;
    f.write_all(bytes)
      .map_err(|e| format!("write {}: {e}", tmp.display()))?;
    f.sync_all()
      .map_err(|e| format!("sync {}: {e}", tmp.display()))?;
  }
  fs::set_permissions(&tmp, perms)
    .map_err(|e| format!("chmod {}: {e}", tmp.display()))?;
  if dest.exists() && cfg!(windows) {
    // Windows rename fails if destination already exists.
    let _ = fs::remove_file(dest);
  }
  fs::rename(&tmp, dest).map_err(|e| {
    let _ = fs::remove_file(&tmp);
    format!("rename {} -> {}: {e}", tmp.display(), dest.display())
  })
}

enum Command {
  Stamp {
    input: PathBuf,
    output: PathBuf,
    full: String,
    slim: Option<String>,
  },
  Verify {
    binary: PathBuf,
    full: String,
    slim: Option<String>,
  },
}

fn parse_args(args: &[String]) -> Result<Command, String> {
  let mut input: Option<PathBuf> = None;
  let mut output: Option<PathBuf> = None;
  let mut verify: Option<PathBuf> = None;
  let mut full: Option<String> = None;
  let mut slim: Option<String> = None;

  let mut i = 0;
  while i < args.len() {
    let flag = args[i].as_str();
    let next = |i: &mut usize| -> Result<String, String> {
      *i += 1;
      args
        .get(*i)
        .cloned()
        .ok_or_else(|| format!("missing value for {flag}"))
    };
    match flag {
      "--input" => input = Some(PathBuf::from(next(&mut i)?)),
      "--output" => output = Some(PathBuf::from(next(&mut i)?)),
      "--verify" => verify = Some(PathBuf::from(next(&mut i)?)),
      "--full" => full = Some(next(&mut i)?),
      "--slim" => slim = Some(next(&mut i)?),
      other => return Err(format!("unknown argument: {other}")),
    }
    i += 1;
  }

  let Some(full) = full else {
    return Err("missing required --full <target=sha256,...>".to_string());
  };

  if let Some(binary) = verify {
    if input.is_some() || output.is_some() {
      return Err("--verify cannot be combined with --input/--output".into());
    }
    return Ok(Command::Verify { binary, full, slim });
  }

  let Some(input) = input else {
    return Err("missing required --input <path> (or --verify <path>)".into());
  };
  let output = output.unwrap_or_else(|| input.clone());
  Ok(Command::Stamp {
    input,
    output,
    full,
    slim,
  })
}

fn run(args: &[String]) -> Result<(), String> {
  match parse_args(args)? {
    Command::Stamp {
      input,
      output,
      full,
      slim,
    } => {
      let payload = format_payload(&full, slim.as_deref())?;
      let original = fs::read(&input)
        .map_err(|e| format!("read {}: {e}", input.display()))?;
      let stamped = stamp_binary_bytes(original, payload.clone())?;
      verify_binary_bytes(&stamped, &payload)?;
      write_atomic(&input, &output, &stamped)?;
      let _ = writeln!(
        std::io::stdout(),
        "stamped {SECTION_NAME} ({} bytes) into {}",
        payload.len(),
        output.display()
      );
      Ok(())
    }
    Command::Verify { binary, full, slim } => {
      let payload = format_payload(&full, slim.as_deref())?;
      let bytes = fs::read(&binary)
        .map_err(|e| format!("read {}: {e}", binary.display()))?;
      verify_binary_bytes(&bytes, &payload)?;
      let _ = writeln!(
        std::io::stdout(),
        "verified {SECTION_NAME} ({} bytes) in {}",
        payload.len(),
        binary.display()
      );
      Ok(())
    }
  }
}

fn main() -> ExitCode {
  let args: Vec<String> = env::args().skip(1).collect();
  match run(&args) {
    Ok(()) => ExitCode::SUCCESS,
    Err(err) => {
      let _ = writeln!(std::io::stderr(), "denort_pin_stamper: {err}");
      ExitCode::FAILURE
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn format_payload_normalizes_and_validates() {
    let a = "A".repeat(64);
    let b = "b".repeat(64);
    let c = "c".repeat(64);
    let payload = format_payload(
      &format!("x86_64-unknown-linux-gnu={a},aarch64-apple-darwin={b}"),
      Some(&format!("aarch64-apple-darwin={c}")),
    )
    .unwrap();
    let text = String::from_utf8(payload).unwrap();
    assert_eq!(
      text,
      format!(
        "{PAYLOAD_HEADER}\nfull=aarch64-apple-darwin={},x86_64-unknown-linux-gnu={}\nslim=aarch64-apple-darwin={}\n",
        "b".repeat(64),
        "a".repeat(64),
        "c".repeat(64),
      )
    );
  }

  #[test]
  fn rejects_malformed_or_conflicting_lists() {
    let a = "a".repeat(64);
    let b = "b".repeat(64);
    assert!(format_payload("", None).is_err());
    assert!(format_payload("x86_64-unknown-linux-gnu=short", None).is_err());
    assert!(format_payload(&format!("x={a},x={b}"), None).is_err());
    assert!(format_payload(&format!("x={a}"), Some("bad")).is_err());
  }

  #[test]
  fn round_trip_stamps_real_host_executable() {
    let exe = env::current_exe().unwrap();
    let original = fs::read(&exe).unwrap();
    let full = format!("aarch64-apple-darwin={}", "1".repeat(64));
    let slim = format!("aarch64-apple-darwin={}", "2".repeat(64));
    let payload = format_payload(&full, Some(&slim)).unwrap();
    let stamped = stamp_binary_bytes(original, payload.clone()).unwrap();
    verify_binary_bytes(&stamped, &payload).unwrap();

    // Tampered expected payload is refused.
    let wrong = format_payload(
      &format!("aarch64-apple-darwin={}", "3".repeat(64)),
      Some(&slim),
    )
    .unwrap();
    assert!(verify_binary_bytes(&stamped, &wrong).is_err());
  }
}
