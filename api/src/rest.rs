// Copyright 2019 The Grin Developers
// Copyright 2024 The MWC Developers
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! RESTful API server to easily expose services as RESTful JSON/HTTP endpoints.
//! Fairly constrained on what the service API must look like by design.
//!
//! To use it, just have your service(s) implement the ApiEndpoint trait and
//! register them on a ApiServer.

use crate::router::{Handler, HandlerObj, ResponseFuture, Router, RouterError};
use crate::web::response;
use mwc_crates::bytes::Bytes;
use mwc_crates::futures::channel::oneshot;
use mwc_crates::http_body_util::BodyExt;
use mwc_crates::hyper::body::Incoming;
use mwc_crates::hyper::service::{service_fn, Service};
use mwc_crates::hyper::{Request, StatusCode};
use mwc_crates::hyper_util::rt::{TokioExecutor, TokioIo};
use mwc_crates::hyper_util::server::conn::auto::Builder as AutoBuilder;
use mwc_crates::log::{debug, error, info, warn};
use mwc_crates::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use mwc_crates::rustls::ServerConfig;
use mwc_crates::rustls_pemfile;
use mwc_crates::serde::{self, Deserialize, Serialize};
use mwc_crates::tokio;
use mwc_crates::tokio::net::TcpListener;
use mwc_crates::tokio_rustls::TlsAcceptor;
use mwc_crates::{rustls, secp};
use mwc_util::run_global_async_block;
use std::fs::File;
use std::net::SocketAddr;
use std::sync::Arc;
use std::{io, thread};

/// Errors that can be returned by an ApiEndpoint implementation.
#[derive(Clone, Eq, PartialEq, Debug, thiserror::Error, Serialize, Deserialize)]
#[serde(crate = "serde")]
pub enum Error {
	#[error("Secp error: {0}")]
	SecpError(secp::Error),
	#[error("API Internal error: {0}")]
	Internal(String),
	#[error("API Bad arguments: {0}")]
	Argument(String),
	#[error("API Not found: {0}")]
	NotFound(String),
	#[error("API Request error: {0}")]
	RequestError(String),
	#[error("API ResponseError error: {0}")]
	ResponseError(String),
	#[error("API Router error: {source:?}")]
	Router {
		#[from]
		source: RouterError,
	},
	#[error("API P2P error: {0}")]
	P2pError(String),
}

impl From<mwc_chain::Error> for Error {
	fn from(error: mwc_chain::Error) -> Error {
		Error::Internal(error.to_string())
	}
}

impl From<secp::Error> for Error {
	fn from(err: secp::Error) -> Self {
		Error::SecpError(err)
	}
}

/// TLS config
#[derive(Clone, Debug)]
pub struct TLSConfig {
	pub certificate: String,
	pub private_key: String,
}

impl TLSConfig {
	pub fn new(certificate: String, private_key: String) -> TLSConfig {
		TLSConfig {
			certificate,
			private_key,
		}
	}

	fn load_certs(&self) -> Result<Vec<CertificateDer<'static>>, Error> {
		let certfile = File::open(&self.certificate).map_err(|e| {
			Error::Internal(format!(
				"load_certs failed to open file {}, {}",
				self.certificate, e
			))
		})?;
		let mut reader = io::BufReader::new(certfile);

		rustls_pemfile::certs(&mut reader)
			.collect::<Result<Vec<_>, _>>()
			.map_err(|e| Error::Internal(format!("failed to load certificate, {}", e)))
	}

	fn load_private_key(&self) -> Result<PrivateKeyDer<'static>, Error> {
		let keyfile = File::open(&self.private_key).map_err(|e| {
			Error::Internal(format!(
				"load_private_key failed to open file {}, {}",
				self.private_key, e
			))
		})?;
		let mut reader = io::BufReader::new(keyfile);

		rustls_pemfile::private_key(&mut reader)
			.map_err(|e| Error::Internal(format!("failed to load private key, {}", e)))?
			.ok_or_else(|| Error::Internal("no private key found".to_string()))
	}

	pub fn build_server_config(&self) -> Result<Arc<rustls::ServerConfig>, Error> {
		let certs = self.load_certs()?;
		let key = self.load_private_key()?;

		let cfg = rustls::ServerConfig::builder()
			.with_no_client_auth()
			.with_single_cert(certs, key)
			.map_err(|e| Error::Internal(format!("set single certificate failed, {}", e)))?;
		Ok(Arc::new(cfg))
	}
}

/// HTTP server allowing the registration of ApiEndpoint implementations.
pub struct ApiServer {
	shutdown_sender: Option<oneshot::Sender<()>>,
}

impl ApiServer {
	/// Creates a new ApiServer that will serve ApiEndpoint implementations
	/// under the root URL.
	pub fn new() -> ApiServer {
		ApiServer {
			shutdown_sender: None,
		}
	}

	/// Starts ApiServer at the provided address.
	/// TODO support stop operation
	pub fn start(
		&mut self,
		addr: SocketAddr,
		router: Router,
		conf: Option<TLSConfig>,
	) -> Result<thread::JoinHandle<()>, Error> {
		match conf {
			Some(conf) => self.start_tls(addr, router, conf),
			None => self.start_no_tls(addr, router),
		}
	}

	/// Starts the ApiServer at the provided address.
	fn start_no_tls(
		&mut self,
		addr: SocketAddr,
		router: Router,
	) -> Result<thread::JoinHandle<()>, Error> {
		if self.shutdown_sender.is_some() {
			return Err(Error::Internal(
				"Can't start HTTP API server, it's running already".to_string(),
			));
		}

		let (tx, mut rx): (oneshot::Sender<()>, oneshot::Receiver<()>) = oneshot::channel();
		self.shutdown_sender = Some(tx);
		thread::Builder::new()
			.name("apis".to_string())
			.spawn(move || {
				let server = async move {
					let listener = TcpListener::bind(addr).await.map_err(|e| {
						Error::Internal(format!("Unable to bind to {:?}, {}", addr, e))
					})?;

					loop {
						tokio::select! {
							_ = &mut rx => {
								break;
							}
							accepted = listener.accept() => {
								let (stream, _peer_addr) = match accepted {
									Ok(v) => v,
									Err(e) => {
										warn!("Error accepting connection: {}", e);
										continue;
									}
								};

								let router = router.clone();
								tokio::spawn(async move {
									let io = TokioIo::new(stream);
									let service = service_fn(move |req: Request<Incoming>| {
										let router = router.clone();
										async move {
											let (parts, body) = req.into_parts();
											let body = body
												.collect()
												.await
												.map_err(|e| RouterError::Internal(format!("failed to read request body: {}", e)))?
												.to_bytes();
											router.call(Request::from_parts(parts, body)).await
										}
									});

									if let Err(e) = AutoBuilder::new(TokioExecutor::new())
										.serve_connection_with_upgrades(io, service)
										.await
									{
										warn!("HTTP API connection error: {}", e);
									}
								});
							}
						}
					}

					Ok::<(), Error>(())
				};

				if let Err(e) = run_global_async_block(server) {
					error!("HTTP API server error: {}", e)
				}
			})
			.map_err(|e| Error::Internal(format!("failed to spawn API thread. {}", e)))
	}

	/// Starts the TLS ApiServer at the provided address.
	/// TODO support stop operation
	fn start_tls(
		&mut self,
		addr: SocketAddr,
		router: Router,
		conf: TLSConfig,
	) -> Result<thread::JoinHandle<()>, Error> {
		if self.shutdown_sender.is_some() {
			return Err(Error::Internal(
				"Can't start HTTPS API server, it's running already".to_string(),
			));
		}

		let (tx, mut rx): (oneshot::Sender<()>, oneshot::Receiver<()>) = oneshot::channel();
		self.shutdown_sender = Some(tx);

		// Building certificates here because we want to handle certificates failures with panic.
		// It is a fatal error on node start, not a regular error to log
		let certs = conf.load_certs()?;
		let keys = conf.load_private_key()?;

		let config = ServerConfig::builder()
			.with_no_client_auth()
			.with_single_cert(certs, keys)
			.map_err(|e| {
				Error::Argument(format!("invalid key or certificate {:?}, {}", conf, e))
			})?;

		let acceptor = TlsAcceptor::from(Arc::new(config));

		thread::Builder::new()
			.name("apis".to_string())
			.spawn(move || {
				let server = async move {
					let listener = TcpListener::bind(addr).await.map_err(|e| {
						Error::Internal(format!("Unable to bind to {:?}, {}", addr, e))
					})?;

					loop {
						tokio::select! {
							_ = &mut rx => {
								break;
							}
							accepted = listener.accept() => {
								let (socket, peer_addr) = match accepted {
									Ok(conn) => conn,
									Err(e) => {
										warn!("Error accepting connection: {}", e);
										continue;
									}
								};

								let acceptor = acceptor.clone();
								let router = router.clone();

								tokio::spawn(async move {
									let tls_stream = match acceptor.accept(socket).await {
										Ok(stream) => stream,
										Err(e) => {
											warn!("TLS handshake error from {}: {}", peer_addr, e);
											return;
										}
									};

									let io = TokioIo::new(tls_stream);
									let service = service_fn(move |req: Request<Incoming>| {
										let router = router.clone();
										async move {
											let (parts, body) = req.into_parts();
											let body = body
												.collect()
												.await
												.map_err(|e| RouterError::Internal(format!("failed to read request body: {}", e)))?
												.to_bytes();
											router.call(Request::from_parts(parts, body)).await
										}
									});

									if let Err(e) = AutoBuilder::new(TokioExecutor::new())
										.serve_connection_with_upgrades(io, service)
										.await
									{
										warn!("Error serving TLS connection from {}: {}", peer_addr, e);
									}
								});
							}
						}
					}

					Ok::<(), Error>(())
				};

				if let Err(e) = run_global_async_block(server) {
					error!("HTTP API server error: {}", e)
				}
			})
			.map_err(|e| Error::Internal(format!("failed to spawn API thread. {}", e)))
	}

	/// Stops the API server, it panics in case of error
	pub fn stop(&mut self) -> bool {
		match self.shutdown_sender.as_mut() {
			Some(tx) => {
				let m = oneshot::channel::<()>();
				let tx = std::mem::replace(tx, m.0);
				if tx.send(()).is_err() {
					error!("Failed to stop API server");
					return false;
				}
				info!("API server has been stopped");
				true
			}
			None => {
				error!("Can't stop API server, it's not running or doesn't support stop operation");
				false
			}
		}
	}
}

pub struct LoggingMiddleware {}

impl Handler for LoggingMiddleware {
	fn call(
		&self,
		req: Request<Bytes>,
		mut handlers: Box<dyn Iterator<Item = HandlerObj>>,
	) -> ResponseFuture {
		debug!("REST call: {} {}", req.method(), req.uri().path());
		match handlers.next() {
			Some(handler) => handler.call(req, handlers),
			None => response(StatusCode::INTERNAL_SERVER_ERROR, "no handler found"),
		}
	}
}
