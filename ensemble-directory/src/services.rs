use futures::stream::{FuturesUnordered, StreamExt};
use regex::Regex;
use serde::Serialize;
use std::io;
use std::sync::{Arc, Mutex};
use tokio::io::Interest;
use tokio::net::TcpStream;
use tokio::sync::RwLock;
use tokio::sync::Semaphore;
use tokio::time::{self, timeout, Duration};

use dablib::dab::DabSource;
use dablib::dab::Ensemble;
use dablib::edi_frame_extractor::EdiFrameExtractor;

#[derive(Serialize, Clone, Debug)]
pub struct DirectoryEnsemble {
    pub host: String,
    pub port: u16,
    #[serde(flatten)]
    pub ensemble: Ensemble,
}

#[derive(Serialize)]
pub struct ApiRoot {
    pub ensembles: String,
}

#[derive(Clone, Debug)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
}

#[derive(Clone, Debug)]
pub struct ScanTarget {
    pub host: String,
    pub port_range: (u16, u16),
}

impl std::str::FromStr for ScanTarget {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let re = Regex::new(r"^(?P<host>[^:]+):(?P<start>\d+)(?:-(?P<end>\d+))?$")
            .map_err(|_| "Invalid regex".to_string())?;

        let caps = re
            .captures(s)
            .ok_or_else(|| "Invalid format: must be host:port or host:port-port".to_string())?;

        let host = caps.name("host").unwrap().as_str().to_string();
        let start_port = caps
            .name("start")
            .unwrap()
            .as_str()
            .parse::<u16>()
            .map_err(|_| "Invalid start port".to_string())?;
        let end_port = match caps.name("end") {
            Some(m) => m
                .as_str()
                .parse::<u16>()
                .map_err(|_| "Invalid end port".to_string())?,
            None => start_port,
        };

        Ok(Self {
            host,
            port_range: (start_port, end_port),
        })
    }
}

#[derive(Clone)]
pub struct DirectoryService {
    pub ensembles: Arc<RwLock<Vec<DirectoryEnsemble>>>,
    pub scan_targets: Vec<ScanTarget>,
    pub scan_interval: u64,
    pub scan_timeout: u64,
    pub scan_num_parallel: usize,
    pub scan_num_run: Arc<RwLock<usize>>,
}

impl DirectoryService {
    pub fn new(
        scan_targets: Vec<ScanTarget>,
        scan_interval: u64,
        scan_timeout: u64,
        scan_num_parallel: usize,
    ) -> Arc<Self> {
        let svc = Arc::new(Self {
            ensembles: Arc::new(RwLock::new(Vec::new())),
            scan_targets,
            scan_interval,
            scan_timeout,
            scan_num_parallel,
            scan_num_run: Arc::new(RwLock::new(0)),
        });

        let svc_clone = Arc::clone(&svc);

        tokio::spawn(async move {
            svc_clone.run_scan().await;
        });

        svc
    }

    pub fn get_root(&self) -> ApiRoot {
        ApiRoot {
            ensembles: "/ensembles".into(),
        }
    }

    pub async fn get_ensembles(&self) -> Vec<DirectoryEnsemble> {
        self.ensembles.read().await.clone()
    }

    pub async fn get_num_runs(&self) -> usize {
        *self.scan_num_run.read().await
    }

    async fn run_scan(self: Arc<Self>) {
        let mut interval = time::interval(Duration::from_secs(self.scan_interval));
        interval.tick().await; // eat the first tick

        let endpoints: Vec<Endpoint> = self
            .scan_targets
            .iter()
            .flat_map(|target| {
                let (start, end) = target.port_range;
                (start..=end).map(move |port| Endpoint {
                    host: target.host.clone(),
                    port,
                })
            })
            .collect();

        let semaphore = Arc::new(Semaphore::new(self.scan_num_parallel));

        loop {
            let mut scans = FuturesUnordered::new();

            for endpoint in &endpoints {
                let permit = semaphore.clone().acquire_owned().await.unwrap();
                let endpoint = endpoint.clone();
                let scan_timeout = self.scan_timeout;

                scans.push(tokio::spawn(async move {
                    let result = scan(endpoint, scan_timeout).await;
                    drop(permit); // release slot for next scan
                    result
                }));
            }

            let mut ensembles = Vec::new();

            while let Some(result) = scans.next().await {
                match result {
                    Ok(Ok(ensemble)) => {
                        tracing::debug!(
                            "Scanned endpoint: {} {} - 0x{:4X} - {}",
                            ensemble.host,
                            ensemble.port,
                            ensemble.ensemble.eid.unwrap_or(0),
                            ensemble.ensemble.label.as_deref().unwrap_or("-")
                        );
                        ensembles.push(ensemble);
                    }
                    Ok(Err(err)) => {
                        tracing::error!("Failed to scan ensemble: {}", err);
                    }
                    Err(join_err) => {
                        tracing::error!("Join error in scan task: {}", join_err);
                    }
                }
            }

            {
                let mut lock = self.ensembles.write().await;
                *lock = ensembles;
            }

            *self.scan_num_run.write().await += 1;

            interval.tick().await;
        }
    }
}

async fn scan(endpoint: Endpoint, scan_timeout: u64) -> anyhow::Result<DirectoryEnsemble> {
    let timeout_ms = scan_timeout * 1000;

    let uri = format!("{}:{}", endpoint.host, endpoint.port);

    let stream = match timeout(
        Duration::from_millis(timeout_ms),
        TcpStream::connect(uri.clone()),
    )
    .await
    {
        Ok(Ok(stream)) => stream,
        Ok(Err(e)) => anyhow::bail!("Failed to connect to {}: {}", uri, e),
        Err(_) => anyhow::bail!("Timeout connecting to {}", uri),
    };

    let mut filled = 0;
    let mut extractor = EdiFrameExtractor::new();

    let (done_tx, mut done_rx) = tokio::sync::oneshot::channel::<Ensemble>();
    let done_tx = Arc::new(Mutex::new(Some(done_tx)));

    let mut source = DabSource::new(
        None,
        Some(Box::new({
            let done_tx = Arc::clone(&done_tx);
            move |ensemble: &Ensemble| {
                if ensemble.complete {
                    let mut guard = done_tx.lock().unwrap();
                    if let Some(tx) = guard.take() {
                        let _ = tx.send(ensemble.clone());
                    }
                }
            }
        })),
        None,
    );

    loop {
        tokio::select! {
            Ok(ensemble) = &mut done_rx => {
                return Ok(DirectoryEnsemble {
                    ensemble,
                    host: endpoint.host.clone(),
                    port: endpoint.port,
                });
            }
            ready = timeout(Duration::from_millis(timeout_ms), stream.ready(Interest::READABLE)) => {
                match ready {
                    Ok(Ok(ready)) => {
                    if ready.is_readable() {
                        match stream.try_read(&mut extractor.frame.data[filled..]) {
                            Ok(0) => {
                                tracing::info!("Connection closed by peer");
                                anyhow::bail!("Connection closed before ensemble complete");
                            }
                            Ok(n) => {
                                filled += n;
                                if filled < extractor.frame.data.len() {
                                    continue;
                                }
                                if let Some(offset) = extractor.frame.find_sync_magic() {
                                    if offset > 0 {
                                        extractor.frame.data.copy_within(offset.., 0);
                                        filled -= offset;
                                        continue;
                                    }
                                    if extractor.frame.check_completed() {
                                        source.feed(&extractor.frame.data).await;
                                        extractor.frame.reset();
                                        filled = 0;
                                    }
                                }
                            }
                            Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                            Err(e) => anyhow::bail!("Read error: {}", e),
                        }
                    }
                     }
                    Ok(Err(e)) => anyhow::bail!("Stream error: {}", e),
                    Err(_) => anyhow::bail!("No data from stream for 5s"),
                }
            }
        }
    }
}
