//! A private socketpair carries DMA-BUFs and large software paints.
//! stdout orders these packets with navigation, popup and close events.
use super::{D, Route, size};
use anyhow::{Context, Result, ensure};
use rustix::net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, recvmsg};
use std::{
    io::IoSliceMut,
    mem::MaybeUninit,
    os::{
        fd::{AsRawFd, OwnedFd},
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

fn descriptor(socket: &UnixStream) -> Result<OwnedFd> {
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
    control
        .drain()
        .find_map(|m| match m {
            RecvAncillaryMessage::ScmRights(mut fds) => fds.next(),
            _ => None,
        })
        .context("missing frame descriptor")
}

// The CEF UI thread reuses one sealed slot across all large paints.
// Map it only once and keep the reader's borrow inside the handshake.
#[derive(Default)]
pub(super) struct Software(Option<memmap2::MmapRaw>);

impl Software {
    pub(super) fn present(
        &mut self,
        mut socket: &UnixStream,
        route: Option<Route>,
        payload: &str,
    ) -> Result<()> {
        use std::{fs::File, io::Write};
        if self.0.is_none() {
            let slot = File::from(descriptor(socket)?);
            // SAFETY: F_GET_SEALS takes a live file descriptor and no pointer.
            let seals = unsafe { libc::fcntl(slot.as_raw_fd(), libc::F_GET_SEALS) };
            ensure!(
                seals >= 0
                    && seals & libc::F_SEAL_SHRINK != 0
                    && slot.metadata()?.len() == 128 * 1024 * 1024,
                "invalid frame slot"
            );
            self.0 = Some(memmap2::MmapOptions::new().map_raw_read_only(&slot)?);
        }
        let Some(route) = route else {
            socket.write_all(b"1")?;
            return Ok(());
        };
        let [width, height, x, y, w, h]: [i32; 6] = serde_json::from_str(payload)?;
        ensure!(
            (1..=16384).contains(&width)
                && (1..=16384).contains(&height)
                && width as u64 * height as u64 <= 32 * 1024 * 1024
                && (1..=width).contains(&w)
                && (1..=height).contains(&h)
                && (0..=width - w).contains(&x)
                && (0..=height - h).contains(&y),
            "invalid shared patch"
        );
        let map = self.0.as_ref().unwrap();
        // SAFETY: validated dimensions fit the non-shrinkable mapping. The
        // helper waits for our ack before writing again. The synchronous
        // upload copies the data before returning and retains no reference.
        let pixels =
            unsafe { std::slice::from_raw_parts(map.as_ptr(), w as usize * h as usize * 4) };
        let size = size(D(width), D(height));
        let region = gpui::Bounds::new(gpui::point(D(x), D(y)), gpui::size(D(w), D(h)));
        let frame = route.target(None);
        if let Some(device) = route.device.as_ref() {
            let texture = frame.lock().unwrap().image.texture(device.as_ref(), size)?;
            texture.write(region, pixels)?;
        } else {
            frame
                .lock()
                .unwrap()
                .image
                .update(size, region, pixels.to_vec())?;
        }
        socket.write_all(b"1")?;
        route.notify(frame, size, None);
        Ok(())
    }
}

pub(super) fn present(socket: &UnixStream, route: Option<Route>, payload: &str) -> Result<()> {
    use std::io::Write;
    let fd = descriptor(socket)?;
    let Some(route) = route else {
        return (&*socket).write_all(b"1").map_err(Into::into);
    };
    let (width, height, stride, offset, modifier, bgra, popup, damage): (
        i32,
        i32,
        u32,
        u64,
        u64,
        bool,
        Option<(i32, i32)>,
        Option<[i32; 4]>,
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
            damage,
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

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
    use std::{
        fs::File,
        io::{IoSlice, Read},
        os::fd::{AsFd, FromRawFd},
    };

    fn send_slot(socket: &UnixStream, slot: &File) -> Result<()> {
        let mut buf = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let fds = [slot.as_fd()];
        let mut control = SendAncillaryBuffer::new(&mut buf);
        assert!(control.push(SendAncillaryMessage::ScmRights(&fds)));
        sendmsg(
            socket,
            &[IoSlice::new(b"s")],
            &mut control,
            SendFlags::empty(),
        )?;
        Ok(())
    }

    #[test]
    fn shared_slot_is_sealed_and_reused_after_a_view_closes() -> Result<()> {
        let (reader, mut writer) = UnixStream::pair()?;
        // SAFETY: memfd_create accepts a terminated name and creates a new fd.
        let fd = unsafe {
            libc::memfd_create(
                c"paint-test".as_ptr(),
                libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
            )
        };
        ensure!(fd >= 0);
        // SAFETY: ownership of this new descriptor moves into File once.
        let file = unsafe { File::from_raw_fd(fd) };
        file.set_len(128 * 1024 * 1024)?;
        let mut slot = Software::default();
        send_slot(&writer, &file)?;
        assert!(slot.present(&reader, None, "[]").is_err());
        // SAFETY: the descriptor is live and F_ADD_SEALS takes an integer.
        let result = unsafe {
            libc::fcntl(
                fd,
                libc::F_ADD_SEALS,
                libc::F_SEAL_SHRINK | libc::F_SEAL_GROW,
            )
        };
        assert_eq!(result, 0);
        send_slot(&writer, &file)?;
        slot.present(&reader, None, "[]")?;
        let (events, rx) = async_channel::unbounded();
        let route = Route {
            device: None,
            events,
            frame: Default::default(),
        };
        slot.present(&reader, Some(route.clone()), "[2,1,0,0,2,1]")?;
        assert!(rx.try_recv().is_ok());
        slot.present(&reader, Some(route.clone()), "[2,1,1,0,1,1]")?;
        let mut ack = [0; 3];
        writer.read_exact(&mut ack)?;
        assert_eq!(&ack, b"111");
        assert!(slot.present(&reader, Some(route), "[2,1,1,0,2,1]").is_err());
        Ok(())
    }
}
