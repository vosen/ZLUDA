use std::{
    ffi::{CStr, CString, OsStr, OsString},
    iter,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
};
use windows::{
    core::{BOOL, PCWSTR},
    Win32::{
        Globalization::{GetACP, WideCharToMultiByte, CP_ACP, CP_UTF8, WC_NO_BEST_FIT_CHARS},
        Storage::FileSystem::GetShortPathNameW,
    },
};

pub const GUID: windows::core::GUID =
    windows::core::GUID::from_u128(0x2f32c748f0f2045f42a9c63ef71c3d27);

// Data is packed as
// * null-terminated UTF-16 strings for 32bit redirects (known length)
// * null-terminated UTF-16 strings for 64bit redirects (known length)
// * 16bit length in elements for 32bit injects
// * null-terminated strings for 32bit injects, as returned by inject_path
// * 16bit length in elements for 64bit injects
// * null-terminated strings for 64bit injects, as returned by inject_path

pub fn unpack(
    payload: &[u8],
) -> Option<(
    [Option<&[u16]>; crate::LIBRARIES32.len()],
    [Option<&[u16]>; crate::LIBRARIES64.len()],
    Vec<*const i8>,
    Vec<*const i8>,
)> {
    parser::parse(payload)
}

pub fn pack<'a>(
    paths_32: impl Iterator<Item = Option<&'a OsStr>>,
    paths_64: impl Iterator<Item = Option<&'a OsStr>>,
    injects_32: impl ExactSizeIterator<Item = &'a CStr>,
    injects_64: impl ExactSizeIterator<Item = &'a CStr>,
) -> Vec<u8> {
    let mut result = Vec::new();
    for path in paths_32.chain(paths_64) {
        if let Some(path) = path {
            for c in path.encode_wide() {
                result.extend_from_slice(&c.to_le_bytes());
            }
        }
        result.extend_from_slice(&0u16.to_le_bytes());
    }
    pack_injects(&mut result, injects_32);
    pack_injects(&mut result, injects_64);
    result
}

fn pack_injects<'a>(result: &mut Vec<u8>, paths: impl ExactSizeIterator<Item = &'a CStr>) {
    result.extend_from_slice(&(paths.len() as u16).to_le_bytes());
    for path in paths {
        result.extend_from_slice(path.to_bytes_with_nul());
    }
}

/// Converts the path of a DLL to the bytes that Detours writes in the import table of the new
/// process.
///
/// Windows reads this table in the ANSI code page of the process, not in UTF-8. ASCII is the same
/// in every code page, so the short (8.3) name of the directory is used when the path is not
/// ASCII. Some volumes have no short names: the path is then converted to the ANSI code page.
///
/// The name of the file is never shortened, ZLUDA recognizes its libraries by their names.
pub fn inject_path(path: &Path) -> Result<CString, String> {
    if let Some(path) = ascii(path) {
        return Ok(path);
    }
    if let Some(path) = with_short_directory(path).as_deref().and_then(ascii) {
        return Ok(path);
    }
    ansi(path).ok_or_else(|| {
        format!(
            "Windows cannot load {}: some characters of its path are not in the ANSI code page. Move ZLUDA to a directory with an ASCII name.",
            path.display()
        )
    })
}

fn ascii(path: &Path) -> Option<CString> {
    let path = path.to_str().filter(|path| path.is_ascii())?;
    CString::new(path).ok()
}

// Starts from the closest directory that exists: the 32-bit libraries are optional
fn with_short_directory(path: &Path) -> Option<PathBuf> {
    path.parent()?.ancestors().find_map(|directory| {
        let rest = path.strip_prefix(directory).ok()?;
        Some(short_path(directory)?.join(rest))
    })
}

fn short_path(path: &Path) -> Option<PathBuf> {
    let path = path
        .as_os_str()
        .encode_wide()
        .chain(iter::once(0))
        .collect::<Vec<_>>();
    let path = PCWSTR(path.as_ptr());
    let size = unsafe { GetShortPathNameW(path, None) };
    let mut short = vec![0u16; size as usize];
    let length = unsafe { GetShortPathNameW(path, Some(&mut short)) } as usize;
    if length == 0 || length >= short.len() {
        return None;
    }
    Some(OsString::from_wide(&short[..length]).into())
}

fn ansi(path: &Path) -> Option<CString> {
    let path = path.as_os_str().encode_wide().collect::<Vec<_>>();
    // At most two bytes per UTF-16 unit in a legacy code page and three in UTF-8
    let mut result = vec![0u8; path.len() * 3];
    let mut replaced = BOOL(0);
    // UTF-8 can be the ANSI code page. WideCharToMultiByte then refuses these two parameters
    let (flags, replaced_ptr) = if unsafe { GetACP() } == CP_UTF8 {
        (0, None)
    } else {
        (WC_NO_BEST_FIT_CHARS, Some(&raw mut replaced))
    };
    let length =
        unsafe { WideCharToMultiByte(CP_ACP, flags, &path, Some(&mut result), None, replaced_ptr) };
    if length <= 0 || replaced.as_bool() {
        return None;
    }
    result.truncate(length as usize);
    CString::new(result).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    // What Windows does with the bytes of the import table
    fn read_as_ansi(path: &CStr) -> PathBuf {
        use windows::Win32::Globalization::{MultiByteToWideChar, MULTI_BYTE_TO_WIDE_CHAR_FLAGS};
        let mut wide = vec![0u16; path.count_bytes()];
        let length = unsafe {
            MultiByteToWideChar(
                CP_ACP,
                MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0),
                path.to_bytes(),
                Some(&mut wide),
            )
        };
        OsString::from_wide(&wide[..length as usize]).into()
    }

    fn finds_the_file(directory: &str) {
        let name = format!("{directory} {}", std::process::id());
        let directory = std::env::temp_dir().join(&name);
        fs::create_dir_all(&directory).unwrap();
        let file = directory.join("zluda_redirect.dll");
        fs::write(&file, &name).unwrap();
        match inject_path(&file) {
            Ok(path) => {
                let path = read_as_ansi(&path);
                assert_eq!(path.file_name().unwrap(), "zluda_redirect.dll");
                assert_eq!(fs::read_to_string(&path).unwrap(), name);
            }
            // The volume has no short names
            Err(_) => assert_eq!(ansi(&file), None),
        }
        fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn ascii_path_is_unchanged() {
        let path = Path::new("C:\\Program Files\\zluda\\zluda_redirect.dll");
        assert_eq!(
            inject_path(path).unwrap().as_c_str(),
            c"C:\\Program Files\\zluda\\zluda_redirect.dll"
        );
    }

    #[test]
    fn accented_directory() {
        finds_the_file("dossier préféré");
    }

    #[test]
    fn directory_outside_of_the_code_page() {
        finds_the_file("папка 漢字");
    }

    #[test]
    fn missing_subdirectory() {
        let root = std::env::temp_dir().join(format!("zluda_élève_{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let path = inject_path(&root.join("32").join("zluda_redirect.dll")).unwrap();
        assert!(read_as_ansi(&path).ends_with("32\\zluda_redirect.dll"));
        fs::remove_dir(&root).unwrap();
    }

    #[test]
    fn ansi_refuses_to_replace_characters() {
        if unsafe { GetACP() } == 1252 {
            assert_eq!(ansi(Path::new("C:\\é")).unwrap().to_bytes(), b"C:\\\xe9");
            assert_eq!(ansi(Path::new("C:\\漢")), None);
        }
    }
}

pub(crate) mod parser {
    use std::mem::{self, MaybeUninit};
    use winnow::{binary::*, combinator::*, prelude::*, token::any};

    fn utf16_cstr<'s>(input: &mut &'s [u8]) -> ModalResult<Option<&'s [u16]>> {
        (
            repeat(0.., le_u16.verify(|&val| val != 0)).map(|()| ()),
            le_u16.void(),
        )
            .take()
            .map(|slice: &[u8]| {
                if slice.len() == 2 {
                    None
                } else {
                    Some(bytemuck::cast_slice::<_, u16>(slice))
                }
            })
            .parse_next(input)
    }

    fn utf8_cstr<'s>(input: &mut &'s [u8]) -> ModalResult<&'s [u8]> {
        (
            repeat(0.., any.verify(|&val| val != 0)).map(|()| ()),
            any.void(),
        )
            .take()
            .parse_next(input)
    }

    pub fn parse<'a>(
        mut s: &'a [u8],
    ) -> Option<(
        [Option<&'a [u16]>; crate::LIBRARIES32.len()],
        [Option<&'a [u16]>; crate::LIBRARIES64.len()],
        Vec<*const i8>,
        Vec<*const i8>,
    )> {
        let mut utf16_strs = iterator(&mut s, utf16_cstr);
        let dll_paths32 = array_try_from_fn(|_| (&mut utf16_strs).next())?;
        let dll_paths64 = array_try_from_fn(|_| (&mut utf16_strs).next())?;
        utf16_strs.finish().ok()?;
        let injects_32: Vec<_> =
            length_repeat(le_u16, utf8_cstr.map(|slice| slice.as_ptr().cast()))
                .parse_next(&mut s)
                .ok()?;
        let injects_64: Vec<_> =
            length_repeat(le_u16, utf8_cstr.map(|slice| slice.as_ptr().cast()))
                .parse_next(&mut s)
                .ok()?;
        if s.len() != 0 {
            return None;
        }
        Some((dll_paths32, dll_paths64, injects_32, injects_64))
    }

    fn array_try_from_fn<T, const N: usize>(
        mut fn_: impl FnMut(usize) -> Option<T>,
    ) -> Option<[T; N]> {
        let mut array = [const { MaybeUninit::uninit() }; N];
        for i in 0..N {
            array[i].write(fn_(i)?);
        }
        unsafe { mem::transmute_copy(&Some(array)) }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn utf16_cstr(s: &str) -> Vec<u8> {
            let mut out = Vec::new();
            for c in s.encode_utf16() {
                out.extend_from_slice(&c.to_le_bytes());
            }
            out.extend_from_slice(&[0, 0]);
            out
        }

        fn utf8_cstr(s: &str) -> Vec<u8> {
            let mut out = s.as_bytes().to_vec();
            out.push(0);
            out
        }

        fn wide(s: &str) -> Vec<u16> {
            s.encode_utf16().chain(std::iter::once(0)).collect()
        }

        fn redirects(paths32: &[&str], paths64: &[&str]) -> Vec<u8> {
            let mut out = Vec::new();
            for path in paths32.iter().chain(paths64.iter()) {
                out.extend_from_slice(&utf16_cstr(path));
            }
            out
        }

        fn push_injects(out: &mut Vec<u8>, paths: &[&str]) {
            out.extend_from_slice(&(paths.len() as u16).to_le_bytes());
            for path in paths {
                out.extend_from_slice(&utf8_cstr(path));
            }
        }

        fn build_payload(
            paths32: &[&str],
            paths64: &[&str],
            injects32: &[&str],
            injects64: &[&str],
        ) -> Vec<u8> {
            let mut out = redirects(paths32, paths64);
            push_injects(&mut out, injects32);
            push_injects(&mut out, injects64);
            out
        }

        fn inject_str<'a>(payload: &'a [u8], ptr: *const i8) -> &'a [u8] {
            let offset = ptr as usize - payload.as_ptr() as usize;
            let rest = &payload[offset..];
            &rest[..rest.iter().position(|&b| b == 0).unwrap()]
        }

        #[test]
        fn parses_empty_payload() {
            let payload = build_payload(&[""; 2], &[""; crate::LIBRARIES64.len()], &[], &[]);
            let (paths32, paths64, injects32, injects64) = parse(&payload).unwrap();
            assert_eq!(paths32, [None, None]);
            assert_eq!(paths64, [None; crate::LIBRARIES64.len()]);
            assert!(injects32.is_empty());
            assert!(injects64.is_empty());
        }

        #[test]
        fn parses_redirects() {
            let payload = build_payload(
                &["C:\\zluda\\nvcuda.dll", ""],
                &[
                    "",
                    "C:\\zluda\\nvml.dll",
                    "",
                    "",
                    "",
                    "",
                    "",
                    "",
                    "",
                    "C:\\zluda\\nvrtc.dll",
                ],
                &[],
                &[],
            );
            let (paths32, paths64, _, _) = parse(&payload).unwrap();
            assert_eq!(paths32[0], Some(&wide("C:\\zluda\\nvcuda.dll")[..]));
            assert_eq!(paths32[1], None);
            assert_eq!(paths64[0], None);
            assert_eq!(paths64[1], Some(&wide("C:\\zluda\\nvml.dll")[..]));
            assert_eq!(paths64[9], Some(&wide("C:\\zluda\\nvrtc.dll")[..]));
        }

        #[test]
        fn parses_non_ascii_redirect() {
            let payload = build_payload(&["C:\\ZŁUDA\\nvcuda.dll", ""], &[""; crate::LIBRARIES64.len()], &[], &[]);
            let (paths32, _, _, _) = parse(&payload).unwrap();
            assert_eq!(paths32[0], Some(&wide("C:\\ZŁUDA\\nvcuda.dll")[..]));
        }

        #[test]
        fn parses_injects() {
            let payload = build_payload(&[""; 2], &[""; crate::LIBRARIES64.len()], &["a.dll", "b.dll"], &["c.dll"]);
            let (_, _, injects32, injects64) = parse(&payload).unwrap();
            assert_eq!(injects32.len(), 2);
            assert_eq!(injects64.len(), 1);
            assert_eq!(inject_str(&payload, injects32[0]), &b"a.dll"[..]);
            assert_eq!(inject_str(&payload, injects32[1]), &b"b.dll"[..]);
            assert_eq!(inject_str(&payload, injects64[0]), &b"c.dll"[..]);
        }

        #[test]
        fn parses_empty_inject_strings() {
            let payload = build_payload(&[""; 2], &[""; crate::LIBRARIES64.len()], &[""], &["", ""]);
            let (_, _, injects32, injects64) = parse(&payload).unwrap();
            assert_eq!(injects32.len(), 1);
            assert_eq!(injects64.len(), 2);
            assert_eq!(inject_str(&payload, injects32[0]), &b""[..]);
            assert_eq!(inject_str(&payload, injects64[0]), &b""[..]);
            assert_eq!(inject_str(&payload, injects64[1]), &b""[..]);
        }

        #[test]
        fn rejects_truncated_redirects() {
            let payload = redirects(&[""; 1], &[""; crate::LIBRARIES64.len()]);
            assert!(parse(&payload).is_none());
        }

        #[test]
        fn rejects_unterminated_redirect() {
            let payload = [b'a', 0, b'b', 0];
            assert!(parse(&payload).is_none());
        }

        #[test]
        fn rejects_truncated_injects() {
            let mut payload = redirects(&[""; 2], &[""; crate::LIBRARIES64.len()]);
            payload.extend_from_slice(&2u16.to_le_bytes());
            payload.extend_from_slice(&utf8_cstr("a.dll"));
            assert!(parse(&payload).is_none());
        }

        #[test]
        fn rejects_missing_injects64() {
            let mut payload = redirects(&[""; 2], &[""; crate::LIBRARIES64.len()]);
            push_injects(&mut payload, &["a.dll"]);
            assert!(parse(&payload).is_none());
        }
    }
}
