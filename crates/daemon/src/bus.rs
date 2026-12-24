//! The connection to the system bus.

use async_executor::LocalExecutor;
use async_io::Async;
use futures_lite::{AsyncReadExt as _, io::BufReader};
use std::{
    io,
    os::{fd::OwnedFd, unix::net::UnixStream},
    sync::Arc,
};
use zbus::{
    Connection,
    connection::{
        Builder,
        socket::{ReadHalf, Split, WriteHalf},
    },
};

const SOCKET: &str = "/run/dbus/system_bus_socket";

/// Reads from the bus like zbus itself, with two differences. It reads ahead, because two system
/// calls for each message are too slow when somebody floods us with small ones: they would queue up
/// in front of everybody else's. And it does not claim to take file descriptors, so the bus refuses
/// messages that carry any.
#[derive(Debug)]
struct Reader(BufReader<Async<UnixStream>>);

#[async_trait::async_trait]
impl ReadHalf for Reader {
    async fn recvmsg(&mut self, buffer: &mut [u8]) -> io::Result<(usize, Vec<OwnedFd>)> {
        Ok((self.0.read(buffer).await?, Vec::new()))
    }
}

/// Everything on the connection happens on the thread of `executor`, so nothing here needs locks.
pub async fn connect(executor: &LocalExecutor<'static>) -> zbus::Result<Connection> {
    let stream = Async::<UnixStream>::connect(SOCKET).await?;
    let writer: Box<dyn WriteHalf> = Box::new(Arc::new(Async::new(stream.get_ref().try_clone()?)?));
    let reader: Box<dyn ReadHalf> = Box::new(Reader(BufReader::with_capacity(64 * 1024, stream)));
    let conn = Builder::socket(Split::new(reader, writer)).internal_executor(false).build().await?;
    let zbus = conn.clone();
    executor
        .spawn(async move {
            loop {
                zbus.executor().tick().await;
            }
        })
        .detach();
    Ok(conn)
}
