//! A private socketpair transfers one file descriptor per accelerated paint.
//! stdout orders these packets with navigation, popup and close events.
use super::{D, Route, size};
use anyhow::{Context, Result, ensure};
use rustix::net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, recvmsg};
use std::{
    io::IoSliceMut,
    mem::MaybeUninit,
    os::{
        fd::AsRawFd,
        unix::{net::UnixStream, process::CommandExt},
    },
    process::Command,
};

pub(super) fn channel(command: &mut Command) -> Result<(UnixStream, UnixStream)> {
    let (parent, child) = UnixStream::pair()?;
    let fd = child.as_raw_fd();
    command.env("HERDR_WEBVIEW_SOCKET", fd.to_string());
    // SAFETY: only async-signal-safe fcntl runs between fork and exec. The
    // parent's copy stays CLOEXEC even during simultaneous browser starts.
    unsafe {
        command.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok((parent, child))
}

pub(super) fn present(socket: &UnixStream, route: Option<Route>, payload: &str) -> Result<()> {
    use std::io::Write;
    let mut buf = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = RecvAncillaryBuffer::new(&mut buf);
    let mut byte = [0; 1];
    let msg = recvmsg(
        socket,
        &mut [IoSliceMut::new(&mut byte)],
        &mut control,
        RecvFlags::CMSG_CLOEXEC,
    )?;
    ensure!(msg.bytes == 1, "missing shared image");
    let fd = control
        .drain()
        .find_map(|m| match m {
            RecvAncillaryMessage::ScmRights(mut fds) => fds.next(),
            _ => None,
        })
        .context("missing DMA-BUF")?;
    let Some(route) = route else {
        return (&*socket).write_all(b"1").map_err(Into::into);
    };
    let (width, height, stride, offset, modifier, bgra, popup): (
        i32,
        i32,
        u32,
        u64,
        u64,
        bool,
        Option<(i32, i32)>,
    ) = serde_json::from_str(payload)?;
    let size = size(D(width), D(height));
    let frame = route.target(popup);
    let upload = || -> Result<()> {
        ensure!(
            (1..=16384).contains(&width)
                && (1..=16384).contains(&height)
                && width as u64 * height as u64 <= 32 * 1024 * 1024,
            "invalid shared texture"
        );
        let device = route.device.as_deref().context("missing DMA-BUF device")?;
        let texture = frame.lock().unwrap().image.texture(device, size)?;
        texture.import(gpui::DmaBuf {
            fd,
            stride,
            offset,
            modifier,
            bgra,
        })
    };
    let result = upload();
    // Complete the CEF callback before enqueuing any UI notification.
    (&*socket).write_all(if result.is_ok() { b"1" } else { b"0" })?;
    match result {
        Ok(()) => route.notify(frame, size, popup),
        Err(error) => tracing::warn!("web view DMA-BUF unavailable: {error:#}"),
    }
    Ok(())
}
