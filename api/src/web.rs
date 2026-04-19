// Copyright 2026 The MWC Developers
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

use crate::rest::*;
use crate::router::ResponseFuture;
use mwc_crates::bytes::Bytes;
use mwc_crates::futures::future::ok;
use mwc_crates::http_body_util::Full;
use mwc_crates::hyper::{Request, Response, StatusCode};
use mwc_crates::serde::{Deserialize, Serialize};
use mwc_crates::serde_json;
use mwc_crates::url::form_urlencoded;
use std::collections::HashMap;
use std::io::Cursor;

/// Parse request body
pub async fn parse_body<T>(req: Request<Bytes>) -> Result<T, Error>
where
	for<'de> T: Deserialize<'de> + Send + 'static,
{
	let raw = req.into_body();

	let cursor = Cursor::new(raw);
	serde_json::from_reader(cursor)
		.map_err(|e| Error::RequestError(format!("Invalid request body (expected json), {}", e)))
}

/// Convert Result to ResponseFuture
pub fn result_to_response<T>(res: Result<T, Error>) -> ResponseFuture
where
	T: Serialize,
{
	match res {
		Ok(s) => json_response_pretty(&s),
		Err(e) => match e {
			Error::Argument(msg) => response(StatusCode::BAD_REQUEST, msg.clone()),
			Error::RequestError(msg) => response(StatusCode::BAD_REQUEST, msg.clone()),
			Error::NotFound(msg) => response(StatusCode::NOT_FOUND, msg.clone()),
			Error::Internal(msg) => response(StatusCode::INTERNAL_SERVER_ERROR, msg.clone()),
			Error::ResponseError(msg) => response(StatusCode::INTERNAL_SERVER_ERROR, msg.clone()),
			// place holder
			Error::Router { .. } => response(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
			Error::P2pError(err) => response(
				StatusCode::INTERNAL_SERVER_ERROR,
				format!("P2P Error, {}", err),
			),
			Error::SecpError(e) => response(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
		},
	}
}

/// Utility to serialize a struct into JSON and produce a sensible Response
/// out of it.
pub fn json_response<T>(s: &T) -> ResponseFuture
where
	T: Serialize,
{
	match serde_json::to_string(s) {
		Ok(json) => response(StatusCode::OK, json),
		Err(e) => response(
			StatusCode::INTERNAL_SERVER_ERROR,
			format!("Unable to build respond json, {}", e),
		),
	}
}

/// Pretty-printed version of json response as future
pub fn json_response_pretty<T>(s: &T) -> ResponseFuture
where
	T: Serialize,
{
	match serde_json::to_string_pretty(s) {
		Ok(json) => response(StatusCode::OK, json),
		Err(e) => response(
			StatusCode::INTERNAL_SERVER_ERROR,
			format!("can't create json response: {}", e),
		),
	}
}

/// Text response as HTTP response
pub fn just_response<T: Into<Bytes>>(status: StatusCode, text: T) -> Response<Full<Bytes>> {
	let mut resp = Response::new(Full::new(text.into()));
	*resp.status_mut() = status;
	resp
}

/// Text response as future
pub fn response<T: Into<Bytes>>(status: StatusCode, text: T) -> ResponseFuture {
	Box::pin(ok(just_response(status, text)))
}

pub struct QueryParams {
	params: HashMap<String, Vec<String>>,
}

impl QueryParams {
	pub fn process_multival_param<F, E>(&self, name: &str, mut f: F) -> Result<(), E>
	where
		F: FnMut(&str) -> Result<(), E>,
	{
		if let Some(ids) = self.params.get(name) {
			for id in ids {
				for id in id.split(',') {
					f(id)?;
				}
			}
		}
		Ok(())
	}

	pub fn get(&self, name: &str) -> Option<&String> {
		self.params.get(name).and_then(|v| v.first())
	}
}

impl From<&str> for QueryParams {
	fn from(query_string: &str) -> Self {
		let params = form_urlencoded::parse(query_string.as_bytes())
			.into_owned()
			.fold(HashMap::new(), |mut hm, (k, v)| {
				hm.entry(k).or_insert_with(|| vec![]).push(v);
				hm
			});
		QueryParams { params }
	}
}

impl From<Option<&str>> for QueryParams {
	fn from(query_string: Option<&str>) -> Self {
		match query_string {
			Some(query_string) => Self::from(query_string),
			None => QueryParams {
				params: HashMap::new(),
			},
		}
	}
}

impl From<Request<Bytes>> for QueryParams {
	fn from(req: Request<Bytes>) -> Self {
		Self::from(req.uri().query())
	}
}

#[macro_export]
macro_rules! right_path_element(
	($req: expr) =>(
		match $req.uri().path().trim_end_matches('/').rsplit('/').next() {
			None => return response(StatusCode::BAD_REQUEST, "invalid url"),
			Some(el) => el,
		}
	));

#[macro_export]
macro_rules! must_get_query(
	($req: expr) =>(
		match $req.uri().query() {
			Some(q) => q,
			None => return Err(Error::RequestError( format!("no query string at uri {}",$req.uri())))?,
		}
	));

#[macro_export]
macro_rules! parse_param(
	($param: expr, $name: expr, $default: expr) =>(
	match $param.get($name) {
		None => $default,
		Some(val) =>  match val.parse() {
			Ok(val) => val,
			Err(_) => return Err(Error::RequestError(format!("invalid value of parameter {}", $name))),
		}
	}
	));

#[macro_export]
macro_rules! parse_param_no_err(
	($param: expr, $name: expr, $default: expr) =>(
	match $param.get($name) {
		None => $default,
		Some(val) =>  match val.parse() {
			Ok(val) => val,
			Err(_) => $default,
		}
	}
	));

#[macro_export]
macro_rules! w_fut(
	($p: expr) =>(
		match w($p) {
			Ok(p) => p,
			Err(_) => return response(StatusCode::INTERNAL_SERVER_ERROR, "weak reference upgrade failed" ),
		}
	));
