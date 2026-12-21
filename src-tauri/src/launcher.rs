//! Optional, one-shot quit request from the process that launched this proxy.
use std::ffi::OsStr;
use std::io::{self, Read};

pub fn enabled(background: bool, control: Option<&OsStr>) -> bool {
    background && control == Some(OsStr::new("stdin-v1"))
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn is_pipe(input: &io::Stdin) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{GetFileType, FILE_TYPE_PIPE};
    // SAFETY: The borrowed standard handle stays live during this query.
    // Missing or invalid GUI standard handles return FILE_TYPE_UNKNOWN.
    unsafe { GetFileType(input.as_raw_handle()) == FILE_TYPE_PIPE }
}

#[cfg(unix)]
fn is_pipe(input: &io::Stdin) -> bool {
    use std::fs::File;
    use std::os::fd::AsFd;
    use std::os::unix::fs::FileTypeExt;
    input
        .as_fd()
        .try_clone_to_owned()
        .and_then(|fd| File::from(fd).metadata())
        .is_ok_and(|meta| meta.file_type().is_fifo())
}

fn quit_requested(mut input: impl Read) -> bool {
    // The launcher closes its writer to finish a single frame. Read at most
    // one byte beyond it so trailing commands or junk never trigger a quit.
    let mut frame = [0; 5];
    input.read_exact(&mut frame).is_ok()
        && &frame == b"quit\n"
        && matches!(input.read(&mut [0]), Ok(0))
}

pub fn listen(quit: impl FnOnce() + Send + 'static) -> io::Result<()> {
    let input = io::stdin();
    if is_pipe(&input) {
        // A blocking pipe must not hold up the UI, runtime, or normal tray exit.
        std::thread::Builder::new()
            .name("launcher-quit".into())
            .spawn(move || {
                if quit_requested(input.lock()) {
                    quit();
                }
            })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_background_and_exact_opt_in() {
        let token = Some(OsStr::new("stdin-v1"));
        assert!(enabled(true, token));
        assert!(!enabled(false, token));
        assert!(!enabled(true, None));
        assert!(!enabled(true, Some(OsStr::new("STDIN-V1"))));
    }

    #[test]
    fn accepts_only_one_complete_frame_even_across_reads() {
        assert!(quit_requested(&b"quit\n"[..]));
        assert!(quit_requested(b"qu".chain(&b"it\n"[..])));
        for other in [
            "",
            "qu",
            "quit",
            "QUIT\n",
            "quit\r\n",
            "quit\n!",
            "quit\nquit\n",
        ] {
            assert!(!quit_requested(other.as_bytes()));
        }
    }

    #[test]
    fn bounded_even_on_an_unending_stream() {
        let mut input = b"quit\n".chain(io::repeat(0)).take(1000);
        assert!(!quit_requested(&mut input));
        assert_eq!(input.limit(), 994);
    }
}
