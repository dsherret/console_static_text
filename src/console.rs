use crate::ConsoleSize;

// terminal_size uses stdout by default, but we want to use stderr because
// that's what we output to by default

#[cfg(windows)]
pub fn size() -> Option<ConsoleSize> {
  use std::os::windows::io::AsRawHandle;

  let handle = std::io::stderr().as_raw_handle();
  terminal_size::terminal_size_using_handle(handle).map(|(w, h)| ConsoleSize {
    cols: Some(w.0),
    rows: Some(h.0),
  })
}

#[cfg(unix)]
pub fn size() -> Option<ConsoleSize> {
  use std::os::unix::io::AsRawFd;

  let fd = std::io::stderr().as_raw_fd();
  terminal_size::terminal_size_using_fd(fd).map(|(w, h)| ConsoleSize {
    cols: Some(w.0),
    rows: Some(h.0),
  })
}

#[cfg(not(any(unix, windows)))]
pub fn size() -> Option<ConsoleSize> {
  None
}
