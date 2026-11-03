//! EDI/TCP output with a bounded queue for each consumer.

use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use tracing::{debug, info, warn};

const CLIENT_QUEUE_CAPACITY: usize = 32;

struct Client {
    id: u64,
    peer: SocketAddr,
    frames: SyncSender<Arc<Vec<u8>>>,
    stream: TcpStream,
}

type Clients = Arc<Mutex<Vec<Client>>>;

pub struct EdiServer {
    clients: Clients,
    stopped: Arc<AtomicBool>,
    listener: Option<JoinHandle<()>>,
}

impl EdiServer {
    pub fn bind(address: SocketAddr) -> io::Result<Self> {
        let listener = TcpListener::bind(address)?;
        listener.set_nonblocking(true)?;
        info!(addr = %listener.local_addr()?, "EDI/TCP listening");

        let clients = Arc::new(Mutex::new(Vec::new()));
        let stopped = Arc::new(AtomicBool::new(false));
        let shared = Arc::clone(&clients);
        let stop = Arc::clone(&stopped);
        let listener = thread::Builder::new()
            .name("edi-listener".into())
            .spawn(move || {
                let mut next_id = 0;
                while !stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, peer)) => {
                            next_id += 1;
                            if let Err(error) = add_client(&shared, stream, peer, next_id) {
                                warn!(%peer, %error, "Cannot start EDI client");
                            }
                        }
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(20));
                        }
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                        Err(error) => {
                            warn!(%error, "EDI accept failed");
                            thread::sleep(Duration::from_millis(100));
                        }
                    }
                }
            })?;
        Ok(Self {
            clients,
            stopped,
            listener: Some(listener),
        })
    }

    pub fn publish(&self, frame: Vec<u8>) {
        let frame = Arc::new(frame);
        self.clients.lock().unwrap().retain(|client| {
            match client.frames.try_send(Arc::clone(&frame)) {
                Ok(()) => true,
                Err(error) => {
                    if matches!(error, TrySendError::Full(_)) {
                        warn!(peer = %client.peer, "Disconnecting EDI client: output queue is full");
                    }
                    let _ = client.stream.shutdown(Shutdown::Both);
                    false
                }
            }
        });
    }
}

impl Drop for EdiServer {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Relaxed);
        if let Some(listener) = self.listener.take() {
            let _ = listener.join();
        }
        let mut clients = self.clients.lock().unwrap();
        for client in clients.iter() {
            let _ = client.stream.shutdown(Shutdown::Both);
        }
        // Dropping the senders also wakes writers waiting for the next frame.
        clients.clear();
    }
}

fn add_client(
    clients: &Clients,
    mut stream: TcpStream,
    peer: SocketAddr,
    id: u64,
) -> io::Result<()> {
    stream.set_nodelay(true)?;
    stream.set_write_timeout(Some(Duration::from_secs(1)))?;
    stream.set_read_timeout(Some(Duration::from_millis(10)))?;
    let control = stream.try_clone()?;
    let (tx, rx) = mpsc::sync_channel(CLIENT_QUEUE_CAPACITY);
    clients.lock().unwrap().push(Client {
        id,
        peer,
        frames: tx,
        stream: control,
    });

    let shared = Arc::clone(clients);
    if let Err(error) = thread::Builder::new()
        .name("edi-writer".into())
        .spawn(move || {
            info!(%peer, "EDI client connected");
            if let Err(error) = write_frames(&mut stream, rx) {
                debug!(%peer, %error, "EDI client writer stopped");
            }
            shared.lock().unwrap().retain(|client| client.id != id);
            info!(%peer, "EDI client disconnected");
        })
    {
        clients.lock().unwrap().retain(|client| client.id != id);
        return Err(error);
    }
    Ok(())
}

fn write_frames(stream: &mut TcpStream, frames: Receiver<Arc<Vec<u8>>>) -> io::Result<()> {
    loop {
        match frames.recv_timeout(Duration::from_secs(1)) {
            Ok(frame) => stream.write_all(&frame)?,
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
            Err(RecvTimeoutError::Timeout) => {
                // Notice clients closing even while there is no RF lock / no output.
                match stream.read(&mut [0; 1]) {
                    Ok(0) => return Ok(()),
                    Ok(_) => {}
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::WouldBlock
                                | io::ErrorKind::TimedOut
                                | io::ErrorKind::Interrupted
                        ) => {}
                    Err(error) => return Err(error),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn connected_server() -> (EdiServer, TcpStream) {
        // Use add_client directly to avoid racing the listener startup.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let (stream, peer) = listener.accept().unwrap();
        let server = EdiServer::bind("127.0.0.1:0".parse().unwrap()).unwrap();
        add_client(&server.clients, stream, peer, 1).unwrap();
        (server, client)
    }

    #[test]
    fn delivers_frames_in_order_and_closes_clients_on_shutdown() {
        let (server, mut client) = connected_server();
        server.publish(b"first".to_vec());
        server.publish(b"second".to_vec());
        let mut bytes = [0; 11];
        client.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"firstsecond");
        drop(server);
        assert_eq!(client.read(&mut [0; 1]).unwrap(), 0);
    }

    #[test]
    fn removes_disconnected_clients_while_no_frames_are_published() {
        let (server, client) = connected_server();
        drop(client);
        let deadline = Instant::now() + Duration::from_secs(3);
        while !server.clients.lock().unwrap().is_empty() {
            assert!(Instant::now() < deadline, "idle client remained registered");
            thread::sleep(Duration::from_millis(10));
        }
    }
}
