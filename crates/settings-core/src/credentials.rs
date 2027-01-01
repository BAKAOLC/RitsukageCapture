//! Synchronous operations for translation workers. The settings file only holds preferences.
use ritsukage_locale::tr;
use sha2::{Digest, Sha256};

const SERVICE: &str = "RitsukageCapture.Credentials.v1";
const MAX_BYTES: usize = 1024 * 1024;

pub fn translation_key(provider: &str, endpoint: &str) -> String {
    format!(
        "translation/{}/{:X}",
        provider.trim().to_ascii_lowercase(),
        Sha256::digest(endpoint.trim().as_bytes())
    )
}

fn account(key: &str) -> Result<String, String> {
    if key.is_empty()
        || key.len() > 200
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_/:".contains(&b))
    {
        return Err(tr!(credential_invalid_id).into());
    }
    let path = std::path::absolute(crate::data_directory()).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    let path = path.to_string_lossy().to_uppercase();
    #[cfg(windows)]
    let profile = path.as_bytes();
    #[cfg(not(windows))]
    let profile = path.as_os_str().as_encoded_bytes();
    let id = Sha256::new()
        .chain_update(SERVICE)
        .chain_update([0])
        .chain_update(profile)
        .chain_update([0])
        .chain_update(key)
        .finalize();
    Ok(format!("{id:X}"))
}

pub fn read(key: &str) -> Result<Option<String>, String> {
    platform::read(&account(key)?)
}

pub fn write(key: &str, secret: &str) -> Result<(), String> {
    if secret.len() > MAX_BYTES || secret.contains('\0') {
        return Err(tr!(credential_invalid_key).into());
    }
    platform::write(&account(key)?, secret)
}

pub fn delete(key: &str) -> Result<(), String> {
    platform::delete(&account(key)?)
}

fn decode(bytes: &[u8]) -> Result<Option<String>, String> {
    if bytes.len() > MAX_BYTES {
        return Err(tr!(credential_key_too_long).into());
    }
    std::str::from_utf8(bytes)
        .map(|s| Some(s.to_owned()))
        .map_err(|_| tr!(credential_key_decode_failed).into())
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::{
        fs,
        io::{self, Read, Write},
        os::windows::fs::MetadataExt,
        path::PathBuf,
        ptr::{null, null_mut},
    };
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
        },
    };
    use zeroize::Zeroize;

    fn path(account: &str) -> Result<PathBuf, String> {
        const REPARSE_POINT: u32 = 0x400;
        let entry = crate::data_directory()
            .join("credentials")
            .join(format!("{SERVICE}-{account}.dpapi"));
        for part in entry.ancestors().filter(|p| !p.as_os_str().is_empty()) {
            match fs::symlink_metadata(part) {
                Ok(meta) if meta.file_attributes() & REPARSE_POINT != 0 => {
                    return Err(tr!(credential_path_redirected).into())
                }
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.to_string()),
                _ => {}
            }
        }
        Ok(entry)
    }

    fn blob(bytes: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB {
            cbData: bytes.len() as u32,
            pbData: bytes.as_ptr().cast_mut(),
        }
    }

    struct Buffer(CRYPT_INTEGER_BLOB);

    impl Buffer {
        fn bytes(&mut self) -> &mut [u8] {
            if self.0.cbData == 0 {
                return &mut [];
            }
            // A successful DPAPI call transfers ownership of this LocalAlloc buffer.
            unsafe { std::slice::from_raw_parts_mut(self.0.pbData, self.0.cbData as usize) }
        }
    }

    impl Drop for Buffer {
        fn drop(&mut self) {
            self.bytes().zeroize();
            unsafe { LocalFree(self.0.pbData.cast()) };
        }
    }

    pub(super) fn read(account: &str) -> Result<Option<String>, String> {
        const MAX_BLOB: usize = MAX_BYTES + 65536;
        let file = match fs::File::open(path(account)?) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.to_string()),
        };
        let mut encrypted = Vec::new();
        file.take(MAX_BLOB as u64 + 1)
            .read_to_end(&mut encrypted)
            .map_err(|e| e.to_string())?;
        if encrypted.len() > MAX_BLOB {
            return Err(tr!(credential_file_too_large).into());
        }
        let mut out = CRYPT_INTEGER_BLOB::default();
        let ok = unsafe {
            CryptUnprotectData(
                &blob(&encrypted),
                null_mut(),
                &blob(account.as_bytes()),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error().to_string());
        }
        decode(Buffer(out).bytes())
    }

    pub(super) fn write(account: &str, secret: &str) -> Result<(), String> {
        let entry = path(account)?;
        let mut out = CRYPT_INTEGER_BLOB::default();
        let ok = unsafe {
            CryptProtectData(
                &blob(secret.as_bytes()),
                null(),
                &blob(account.as_bytes()),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error().to_string());
        }
        let mut encrypted = Buffer(out);
        let dir = entry.parent().unwrap();
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let mut temp = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
        temp.write_all(encrypted.bytes())
            .map_err(|e| e.to_string())?;
        temp.persist(entry).map_err(|e| e.error.to_string())?;
        Ok(())
    }

    pub(super) fn delete(account: &str) -> Result<(), String> {
        match fs::remove_file(path(account)?) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use core_foundation::{
        base::{CFType, CFTypeRef, TCFType},
        boolean::CFBoolean,
        data::CFData,
        dictionary::{CFDictionaryRef, CFMutableDictionary},
        string::{CFString, CFStringRef},
    };
    use std::ptr::{null, null_mut};

    const MISSING: i32 = -25300;
    const DUPLICATE: i32 = -25299;
    type Query = CFMutableDictionary<CFString, CFType>;

    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        static kSecClass: CFStringRef;
        static kSecClassGenericPassword: CFStringRef;
        static kSecAttrService: CFStringRef;
        static kSecAttrAccount: CFStringRef;
        static kSecAttrSynchronizable: CFStringRef;
        static kSecUseAuthenticationUI: CFStringRef;
        static kSecUseAuthenticationUIFail: CFStringRef;
        static kSecReturnData: CFStringRef;
        static kSecValueData: CFStringRef;
        fn SecItemCopyMatching(query: CFDictionaryRef, result: *mut CFTypeRef) -> i32;
        fn SecItemAdd(query: CFDictionaryRef, result: *mut CFTypeRef) -> i32;
        fn SecItemUpdate(query: CFDictionaryRef, values: CFDictionaryRef) -> i32;
        fn SecItemDelete(query: CFDictionaryRef) -> i32;
    }

    fn query(account: &str) -> Query {
        let mut q = Query::new();
        unsafe {
            let string = CFString::wrap_under_get_rule;
            q.set(
                string(kSecClass),
                string(kSecClassGenericPassword).into_CFType(),
            );
            q.set(
                string(kSecAttrService),
                CFString::new(SERVICE).into_CFType(),
            );
            q.set(
                string(kSecAttrAccount),
                CFString::new(account).into_CFType(),
            );
            q.set(
                string(kSecAttrSynchronizable),
                CFBoolean::false_value().into_CFType(),
            );
            q.set(
                string(kSecUseAuthenticationUI),
                string(kSecUseAuthenticationUIFail).into_CFType(),
            );
        }
        q
    }

    fn check(status: i32) -> Result<(), String> {
        if status == 0 {
            Ok(())
        } else {
            Err(format!("{} ({status})", tr!(cannot_access_keychain)))
        }
    }

    pub(super) fn read(account: &str) -> Result<Option<String>, String> {
        let mut q = query(account);
        unsafe {
            q.set(
                CFString::wrap_under_get_rule(kSecReturnData),
                CFBoolean::true_value().into_CFType(),
            );
            let mut value = null();
            let status = SecItemCopyMatching(q.as_CFTypeRef().cast(), &mut value);
            if status == MISSING {
                return Ok(None);
            }
            check(status)?;
            let data = CFData::wrap_under_create_rule(value.cast());
            decode(if data.is_empty() { &[] } else { data.bytes() })
        }
    }

    pub(super) fn write(account: &str, secret: &str) -> Result<(), String> {
        let q = query(account);
        let mut values = Query::new();
        unsafe {
            let data = CFData::from_buffer(secret.as_bytes()).into_CFType();
            let key = CFString::wrap_under_get_rule(kSecValueData);
            values.set(key.clone(), data.clone());
            let update = || SecItemUpdate(q.as_CFTypeRef().cast(), values.as_CFTypeRef().cast());
            let status = update();
            if status != MISSING {
                return check(status);
            }
            let mut create = query(account);
            create.set(key, data);
            let status = SecItemAdd(create.as_CFTypeRef().cast(), null_mut());
            check(if status == DUPLICATE {
                update()
            } else {
                status
            })
        }
    }

    pub(super) fn delete(account: &str) -> Result<(), String> {
        let q = query(account);
        let status = unsafe { SecItemDelete(q.as_CFTypeRef().cast()) };
        if status == MISSING {
            Ok(())
        } else {
            check(status)
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use libloading::Library;
    use std::{
        ffi::{c_char, c_int, c_void, CStr, CString},
        ptr::{null, null_mut},
        sync::LazyLock,
    };
    use zeroize::Zeroizing;

    type Ptr = *mut c_void;
    type Text = *const c_char;
    type Schema = unsafe extern "C" fn(Text, c_int, ...) -> Ptr;
    type Lookup = unsafe extern "C" fn(Ptr, Ptr, *mut Ptr, ...) -> *mut c_char;
    type Store = unsafe extern "C" fn(Ptr, Text, Text, Text, Ptr, *mut Ptr, ...) -> c_int;
    type Clear = unsafe extern "C" fn(Ptr, Ptr, *mut Ptr, ...) -> c_int;
    type Free = unsafe extern "C" fn(Ptr);

    // Keep GLib types loaded for the process lifetime. Desktop capture still works without libsecret.
    static LIB: LazyLock<Option<Library>> =
        LazyLock::new(|| unsafe { Library::new("libsecret-1.so.0").ok() });

    fn unavailable() -> String {
        tr!(credential_keyring_unavailable).into()
    }

    enum Operation<'a> {
        Read,
        Write(&'a str),
        Delete,
    }

    fn access(account: &str, operation: Operation<'_>) -> Result<Option<String>, String> {
        let lib = LIB.as_ref().ok_or_else(unavailable)?;
        let account = CString::new(account).unwrap();
        let schema_name = CString::new(SERVICE).unwrap();
        let attr = c"account".as_ptr();
        let end = null::<c_char>();
        // These are the synchronous libsecret C APIs. Each attribute list ends in a null pointer.
        unsafe {
            let schema_new = lib
                .get::<Schema>(b"secret_schema_new")
                .map_err(|_| unavailable())?;
            let unref = lib
                .get::<Free>(b"secret_schema_unref")
                .map_err(|_| unavailable())?;
            let free_error = lib
                .get::<Free>(b"g_error_free")
                .map_err(|_| unavailable())?;
            let lookup = lib
                .get::<Lookup>(b"secret_password_lookup_sync")
                .map_err(|_| unavailable())?;
            let store = lib
                .get::<Store>(b"secret_password_store_sync")
                .map_err(|_| unavailable())?;
            let clear = lib
                .get::<Clear>(b"secret_password_clear_sync")
                .map_err(|_| unavailable())?;
            let free_password = lib
                .get::<Free>(b"secret_password_free")
                .map_err(|_| unavailable())?;
            let schema = schema_new(schema_name.as_ptr(), 0, attr, 0 as c_int, end);
            if schema.is_null() {
                return Err(unavailable());
            }
            let mut error = null_mut();
            let mut result = Ok(None);
            match operation {
                Operation::Read => {
                    let value = lookup(schema, null_mut(), &mut error, attr, account.as_ptr(), end);
                    if !value.is_null() {
                        result = decode(CStr::from_ptr(value).to_bytes());
                        free_password(value.cast());
                    }
                }
                Operation::Write(secret) => {
                    let mut password = Zeroizing::new(Vec::with_capacity(secret.len() + 1));
                    password.extend_from_slice(secret.as_bytes());
                    password.push(0);
                    let ok = store(
                        schema,
                        null(),
                        c"RitsukageCapture".as_ptr(),
                        password.as_ptr().cast(),
                        null_mut(),
                        &mut error,
                        attr,
                        account.as_ptr(),
                        end,
                    );
                    if ok == 0 {
                        result = Err(unavailable());
                    }
                }
                Operation::Delete => {
                    clear(schema, null_mut(), &mut error, attr, account.as_ptr(), end);
                }
            }
            unref(schema);
            if !error.is_null() {
                free_error(error);
                return Err(unavailable());
            }
            result
        }
    }

    pub(super) fn read(account: &str) -> Result<Option<String>, String> {
        access(account, Operation::Read)
    }

    pub(super) fn write(account: &str, secret: &str) -> Result<(), String> {
        access(account, Operation::Write(secret)).map(drop)
    }

    pub(super) fn delete(account: &str) -> Result<(), String> {
        access(account, Operation::Delete).map(drop)
    }
}
