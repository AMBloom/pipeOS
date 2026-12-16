//! Who is on the other end of a connection.

use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;

/// The user number and the process number of the process that opened
/// `stream`, as recorded by the kernel when it connected. The caller cannot
/// choose or change them.
///
/// This and the choice of a network card (`announce.rs` in `pipeos`) are the
/// only `unsafe` in the workspace. The standard library's own call for this
/// is not yet stable.
#[allow(unsafe_code)]
pub fn who(stream: &UnixStream) -> io::Result<(u32, u32)> {
    let mut cred = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut len = size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: `cred` is a valid, writable `ucred`, `len` is its exact size,
    // and the descriptor is open for as long as `stream` is borrowed. The
    // kernel writes at most `len` bytes and reports how many it wrote.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut cred).cast(),
            &raw mut len,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    if len as usize != size_of::<libc::ucred>() {
        return Err(io::Error::other("the kernel returned a short answer"));
    }
    Ok((cred.uid, cred.pid.cast_unsigned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_from_this_process_is_from_this_user() {
        let (a, _b) = UnixStream::pair().unwrap();
        #[allow(unsafe_code)]
        // SAFETY: getuid has no preconditions and cannot fail.
        let me = unsafe { libc::getuid() };
        assert_eq!(who(&a).unwrap(), (me, std::process::id()));
    }
}
