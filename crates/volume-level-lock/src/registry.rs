#![cfg(windows)]

use std::{
  env, mem::size_of, os::windows::ffi::OsStrExt, path::PathBuf, slice,
};

use anyhow::{Context, Result};
use windows::{
  core::{w, PCWSTR},
  Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW,
    RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SAM_FLAGS, REG_SZ,
  },
};

const REG_RUN_PATH: PCWSTR =
  w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const REG_VALUE_NAME: PCWSTR = w!("VolumeLevelLock");

struct RegKey(HKEY);

impl Drop for RegKey {
  fn drop(&mut self) {
    // SAFETY: `self.0` was opened by `RegOpenKeyExW` or `RegCreateKeyExW`
    // and is closed once here when the guard drops.
    unsafe {
      let _ = RegCloseKey(self.0);
    }
  }
}

fn open_run_key(access: REG_SAM_FLAGS) -> Option<RegKey> {
  let mut key_handle = HKEY::default();
  // SAFETY: `REG_RUN_PATH` is a module constant, so it outlives the call,
  // and `key_handle` is wrapped in `RegKey` only on success.
  unsafe {
    if RegOpenKeyExW(
      HKEY_CURRENT_USER,
      REG_RUN_PATH,
      Some(0),
      access,
      &mut key_handle,
    )
    .is_err()
    {
      return None;
    }
  }
  Some(RegKey(key_handle))
}

pub fn register_autorun() -> Result<PathBuf> {
  let executable_path = env::current_exe()?;

  // Run entries are stored as a quoted path, because an install
  // directory may contain spaces.
  let mut command: Vec<u16> =
    Vec::with_capacity(executable_path.as_os_str().len() + 3);
  command.push(b'"' as u16);
  command.extend(executable_path.as_os_str().encode_wide());
  command.push(b'"' as u16);
  command.push(0);

  let mut key_handle = HKEY::default();
  // SAFETY: `REG_RUN_PATH` is a module constant, and `key_handle` is
  // wrapped in `RegKey` immediately upon success.
  unsafe {
    RegCreateKeyExW(
      HKEY_CURRENT_USER,
      REG_RUN_PATH,
      Some(0),
      PCWSTR::null(),
      REG_OPTION_NON_VOLATILE,
      KEY_WRITE,
      None,
      &mut key_handle,
      None,
    )
    .ok()
    .context("Failed to create/open registry key for autorun")?;
  }
  let key = RegKey(key_handle);

  // SAFETY: `REG_SZ` is documented to take a NUL-terminated UTF-16
  // string, so the same bytes are read back as a `&[u8]`. `command` is
  // built above, stays alive for the call, and is NUL-terminated.
  unsafe {
    let bytes = slice::from_raw_parts(
      command.as_ptr().cast::<u8>(),
      command.len() * size_of::<u16>(),
    );
    RegSetValueExW(key.0, REG_VALUE_NAME, Some(0), REG_SZ, Some(bytes))
      .ok()
      .context("Failed to write registry value for autorun")?;
  }

  Ok(executable_path)
}

pub fn deregister_autorun() {
  if let Some(key) = open_run_key(KEY_WRITE) {
    // SAFETY: `key.0` is a live handle owned by `RegKey`, and
    // `REG_VALUE_NAME` is a module constant.
    unsafe {
      let _ = RegDeleteValueW(key.0, REG_VALUE_NAME);
    }
  }
}

pub fn is_autorun_registered() -> bool {
  open_run_key(KEY_READ).is_some_and(|key| {
    // SAFETY: `key.0` is a live handle owned by `RegKey`, and passing no
    // out-parameters asks only whether the value exists.
    unsafe {
      RegQueryValueExW(key.0, REG_VALUE_NAME, None, None, None, None).is_ok()
    }
  })
}
