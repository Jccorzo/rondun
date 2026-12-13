//! Windows access lists: whether only this user (and the system's own accounts) may use a file,
//! a folder or the core's pipe (plan 05, 9.1).
//!
//! "Private" means every entry that allows something names this user, SYSTEM or the
//! Administrators group, the access list a folder under the user's profile inherits. A missing
//! (NULL) access list lets everyone in, so it is not private. Entries that only deny are ignored,
//! and so are entries that only pass to children (inherit-only).
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::io;
use std::path::Path;
use windows_sys::Win32::Foundation::{HANDLE, HLOCAL, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSidToSidW, GetNamedSecurityInfoW, GetSecurityInfo, SE_FILE_OBJECT,
    SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::{
    ACE_HEADER, ACL, ACL_SIZE_INFORMATION, AclSizeInformation, DACL_SECURITY_INFORMATION, EqualSid,
    GetAce, GetAclInformation, INHERIT_ONLY_ACE, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
    PSID,
};

/// `ACCESS_ALLOWED_ACE_TYPE`, from a module of windows-sys this crate doesn't turn on.
const ACCESS_ALLOWED: u8 = 0;
/// The other kinds of entry that allow: callback and object entries. Never written by
/// agent-sync; one found is counted as letting someone else in.
const OTHER_ALLOWED: [u8; 4] = [4, 5, 9, 11];

/// A SID made from its text, freed when dropped.
pub(crate) struct Sid(PSID);

impl Sid {
    pub(crate) fn parse(text: &str) -> io::Result<Sid> {
        let w = super::windows::wide(text);
        let mut sid: PSID = std::ptr::null_mut();
        // SAFETY: `w` is NUL-terminated; the SID is freed with LocalFree in Drop.
        if unsafe { ConvertStringSidToSidW(w.as_ptr(), &mut sid) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Sid(sid))
    }

    fn is(&self, other: PSID) -> bool {
        // SAFETY: both are valid SIDs for the call.
        unsafe { EqualSid(self.0, other) != 0 }
    }
}

impl Drop for Sid {
    fn drop(&mut self) {
        // SAFETY: allocated by ConvertStringSidToSidW.
        unsafe {
            LocalFree(self.0 as HLOCAL);
        }
    }
}

/// The accounts a private object may let in: this user, SYSTEM, Administrators.
pub(crate) struct Allowed([Sid; 3]);

impl Allowed {
    pub(crate) fn for_this_user() -> io::Result<Allowed> {
        Ok(Allowed([
            Sid::parse(&super::windows::user_id()?)?,
            Sid::parse("S-1-5-18")?,
            Sid::parse("S-1-5-32-544")?,
        ]))
    }

    fn contains(&self, sid: PSID) -> bool {
        self.0.iter().any(|s| s.is(sid))
    }
}

/// Whether the access list lets in only the allowed accounts.
///
/// # Safety
/// `dacl` is NULL or a valid access list.
pub(crate) unsafe fn acl_is_private(dacl: *const ACL, allowed: &Allowed) -> io::Result<bool> {
    if dacl.is_null() {
        return Ok(false);
    }
    let mut size = ACL_SIZE_INFORMATION {
        AceCount: 0,
        AclBytesInUse: 0,
        AclBytesFree: 0,
    };
    // SAFETY: the caller gives a valid list; `size` is the right type for the class.
    unsafe {
        if GetAclInformation(
            dacl,
            (&mut size as *mut ACL_SIZE_INFORMATION).cast(),
            std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        for i in 0..size.AceCount {
            let mut ace: *mut c_void = std::ptr::null_mut();
            if GetAce(dacl, i, &mut ace) == 0 {
                return Err(io::Error::last_os_error());
            }
            let header = &*(ace as *const ACE_HEADER);
            if u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0 {
                continue;
            }
            if header.AceType == ACCESS_ALLOWED {
                // ACCESS_ALLOWED_ACE: the header, the mask, then the SID.
                let sid = (ace as *mut u8).add(std::mem::size_of::<ACE_HEADER>() + 4) as PSID;
                if !allowed.contains(sid) {
                    return Ok(false);
                }
            } else if OTHER_ALLOWED.contains(&header.AceType) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// Frees a security descriptor the system allocated.
struct Descriptor(PSECURITY_DESCRIPTOR);

impl Drop for Descriptor {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: allocated by Get(Named)SecurityInfo.
            unsafe {
                LocalFree(self.0 as HLOCAL);
            }
        }
    }
}

/// [`crate::is_private`]: the file's or folder's access list.
pub(crate) fn path_is_private(path: &Path) -> io::Result<bool> {
    let w = super::windows::wide(path);
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: `w` is NUL-terminated; the descriptor holds `dacl` and is freed by `Descriptor`.
    let rc = unsafe {
        GetNamedSecurityInfoW(
            w.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut dacl,
            std::ptr::null_mut(),
            &mut sd,
        )
    };
    let _sd = Descriptor(sd);
    if rc != 0 {
        return Err(io::Error::from_raw_os_error(rc as i32));
    }
    // SAFETY: `dacl` points into the descriptor, alive until `_sd` drops.
    unsafe { acl_is_private(dacl, &Allowed::for_this_user()?) }
}

/// Whether a pipe (or another kernel object) is owned by an allowed account and lets in only
/// allowed accounts. The handle needs `READ_CONTROL`, which `GENERIC_READ` includes.
pub(crate) fn handle_is_private(handle: HANDLE) -> io::Result<bool> {
    let mut owner: PSID = std::ptr::null_mut();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: the out pointers point into the descriptor, which `Descriptor` frees.
    let rc = unsafe {
        GetSecurityInfo(
            handle,
            SE_KERNEL_OBJECT,
            DACL_SECURITY_INFORMATION | OWNER_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            &mut dacl,
            std::ptr::null_mut(),
            &mut sd,
        )
    };
    let _sd = Descriptor(sd);
    if rc != 0 {
        return Err(io::Error::from_raw_os_error(rc as i32));
    }
    let allowed = Allowed::for_this_user()?;
    if owner.is_null() || !allowed.contains(owner) {
        return Ok(false);
    }
    // SAFETY: `dacl` points into the descriptor, alive until `_sd` drops.
    unsafe { acl_is_private(dacl, &allowed) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir::TestDir;
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
        SetNamedSecurityInfoW,
    };
    use windows_sys::Win32::Security::{
        GetSecurityDescriptorDacl, PROTECTED_DACL_SECURITY_INFORMATION,
    };

    /// Gives `path` the access list written in SDDL.
    fn set_acl(path: &Path, sddl: &str) {
        let s = super::super::windows::wide(sddl);
        let w = super::super::windows::wide(path);
        // SAFETY: test code; every pointer is valid for its call and the descriptor is freed.
        unsafe {
            let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
            assert_ne!(
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    s.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd,
                    std::ptr::null_mut()
                ),
                0
            );
            let _sd = Descriptor(sd);
            let mut present = 0;
            let mut defaulted = 0;
            let mut dacl: *mut ACL = std::ptr::null_mut();
            assert_ne!(
                GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted),
                0
            );
            let rc = SetNamedSecurityInfoW(
                w.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                dacl,
                std::ptr::null(),
            );
            assert_eq!(rc, 0, "SetNamedSecurityInfoW");
        }
    }

    #[test]
    fn a_folder_only_this_user_can_open_is_private() {
        let dir = TestDir::new("acl");
        let me = super::super::windows::user_id().unwrap();
        let path = dir.path().join("mine");
        std::fs::create_dir(&path).unwrap();
        set_acl(&path, &format!("D:P(A;OICI;FA;;;{me})(A;OICI;FA;;;SY)"));
        assert_eq!(crate::is_private(&path).unwrap(), Some(true));
        // Everyone may read: not private. A deny entry or an inherit-only one changes nothing.
        set_acl(&path, &format!("D:P(A;OICI;FA;;;{me})(A;;FR;;;WD)"));
        assert_eq!(crate::is_private(&path).unwrap(), Some(false));
        set_acl(
            &path,
            &format!("D:P(D;;FA;;;WD)(A;OICIIO;FA;;;BU)(A;OICI;FA;;;{me})"),
        );
        assert_eq!(crate::is_private(&path).unwrap(), Some(true));
        // Leave a list the test folder's cleanup can delete.
        set_acl(&path, &format!("D:P(A;OICI;FA;;;{me})"));
    }

    #[test]
    fn a_missing_path_is_an_error_not_a_verdict() {
        let dir = TestDir::new("acl-missing");
        let err = crate::is_private(&dir.path().join("nothing")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }
}
