//! OS resources for an explicitly opened interactive session.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub(super) use unix::Control;
#[cfg(windows)]
pub(super) use windows::Control;

pub(super) struct Pty {
    pub control: Control,
    pub reader: Box<dyn std::io::Read + Send>,
    pub writer: Box<dyn std::io::Write + Send>,
}

pub(super) fn spawn(shell: &super::Shell, size: super::Size) -> anyhow::Result<Pty> {
    #[cfg(unix)]
    return unix::spawn(shell, size);
    #[cfg(windows)]
    return windows::spawn(shell, size);
}
