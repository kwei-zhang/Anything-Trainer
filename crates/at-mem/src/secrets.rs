//! API keys in Windows Credential Manager, under "Anything Trainer/<name>".
//!
//! Other platforms (development builds only) keep keys in memory for the
//! life of the process.

#[cfg(windows)]
mod imp {
    use windows::Win32::Foundation::ERROR_NOT_FOUND;
    use windows::Win32::Security::Credentials::{
        CRED_FLAGS, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW,
        CredFree, CredReadW, CredWriteW,
    };
    use windows::core::{HSTRING, PWSTR};

    fn target(name: &str) -> HSTRING {
        HSTRING::from(format!("Anything Trainer/{name}"))
    }

    fn not_found(e: &windows::core::Error) -> bool {
        e.code() == ERROR_NOT_FOUND.to_hresult()
    }

    pub fn get(name: &str) -> Result<Option<String>, String> {
        let mut cred: *mut CREDENTIALW = std::ptr::null_mut();
        match unsafe { CredReadW(&target(name), CRED_TYPE_GENERIC, None, &mut cred) } {
            Ok(()) => {
                let c = unsafe { &*cred };
                let bytes = unsafe {
                    std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize)
                };
                let value = String::from_utf8(bytes.to_vec())
                    .map_err(|_| "The saved key is damaged.".to_string());
                unsafe { CredFree(cred as *const _) };
                value.map(Some)
            }
            Err(e) if not_found(&e) => Ok(None),
            Err(e) => Err(format!(
                "Couldn't read the key from Credential Manager: {}",
                e.message()
            )),
        }
    }

    pub fn set(name: &str, value: &str) -> Result<(), String> {
        let mut wide: Vec<u16> = format!("Anything Trainer/{name}")
            .encode_utf16()
            .chain([0])
            .collect();
        let mut blob = value.as_bytes().to_vec();
        let cred = CREDENTIALW {
            Flags: CRED_FLAGS(0),
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(wide.as_mut_ptr()),
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            ..Default::default()
        };
        unsafe { CredWriteW(&cred, 0) }.map_err(|e| {
            format!(
                "Couldn't save the key in Credential Manager: {}",
                e.message()
            )
        })
    }

    pub fn delete(name: &str) -> Result<(), String> {
        match unsafe { CredDeleteW(&target(name), CRED_TYPE_GENERIC, None) } {
            Ok(()) => Ok(()),
            Err(e) if not_found(&e) => Ok(()),
            Err(e) => Err(format!(
                "Couldn't remove the key from Credential Manager: {}",
                e.message()
            )),
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};

    fn store() -> &'static Mutex<HashMap<String, String>> {
        static STORE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
        STORE.get_or_init(Default::default)
    }

    pub fn get(name: &str) -> Result<Option<String>, String> {
        Ok(store().lock().unwrap().get(name).cloned())
    }

    pub fn set(name: &str, value: &str) -> Result<(), String> {
        store().lock().unwrap().insert(name.into(), value.into());
        Ok(())
    }

    pub fn delete(name: &str) -> Result<(), String> {
        store().lock().unwrap().remove(name);
        Ok(())
    }
}

/// The saved secret called `name`, if any.
pub fn get_secret(name: &str) -> Result<Option<String>, String> {
    imp::get(name)
}

/// Save (or replace) the secret called `name`.
pub fn set_secret(name: &str, value: &str) -> Result<(), String> {
    imp::set(name, value)
}

/// Remove the secret called `name`; removing a missing one is fine.
pub fn delete_secret(name: &str) -> Result<(), String> {
    imp::delete(name)
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        assert_eq!(get_secret("test-key").unwrap(), None);
        set_secret("test-key", "sk-1").unwrap();
        assert_eq!(get_secret("test-key").unwrap().as_deref(), Some("sk-1"));
        delete_secret("test-key").unwrap();
        delete_secret("test-key").unwrap();
        assert_eq!(get_secret("test-key").unwrap(), None);
    }
}
