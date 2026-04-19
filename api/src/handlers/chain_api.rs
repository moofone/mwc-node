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

use super::utils::{get_output, get_output_v2, w};
use crate::rest::*;
use crate::router::{Handler, ResponseFuture};
use crate::types::*;
use crate::web::*;
use mwc_core::core::hash::{Hash, Hashed};
use mwc_crates::bytes::Bytes;
use mwc_crates::hyper::{Request, StatusCode};
use mwc_crates::log::{debug, error};
use mwc_crates::secp::pedersen::Commitment;
use mwc_crates::secp::{ContextFlag, Secp256k1};
use std::sync::Weak;

/// Chain handler. Get the head details.
/// GET /v1/chain
pub struct ChainHandler {
	pub chain: Weak<mwc_chain::Chain>,
}

impl ChainHandler {
	pub fn get_tip(&self) -> Result<Tip, Error> {
		let head = w(&self.chain)?
			.head()
			.map_err(|e| Error::Internal(format!("can't get head: {}", e)))?;
		Ok(Tip::from_tip(head))
	}
}

impl Handler for ChainHandler {
	fn get(&self, _req: Request<Bytes>) -> ResponseFuture {
		result_to_response(self.get_tip())
	}
}

/// Chain validation handler.
/// GET /v1/chain/validate
pub struct ChainValidationHandler {
	pub chain: Weak<mwc_chain::Chain>,
}

impl ChainValidationHandler {
	pub fn validate_chain(&self, secp: &Secp256k1, fast_validation: bool) -> Result<(), Error> {
		w(&self.chain)?
			.validate(secp, fast_validation)
			.map_err(|e| {
				Error::Internal(format!(
					"chain fast validation ({}) error: {}",
					fast_validation, e
				))
			})
	}
}

impl Handler for ChainValidationHandler {
	fn get(&self, _req: Request<Bytes>) -> ResponseFuture {
		let secp = match Secp256k1::with_caps(ContextFlag::Commit) {
			Ok(s) => s,
			Err(e) => {
				return response(
					StatusCode::INTERNAL_SERVER_ERROR,
					format!("Secp error, {}", e),
				)
			}
		};
		match w_fut!(&self.chain).validate(&secp, true) {
			Ok(_) => response(StatusCode::OK, "{}"),
			Err(e) => response(
				StatusCode::INTERNAL_SERVER_ERROR,
				format!("chain validation is failed, {}", e),
			),
		}
	}
}

/// Chain compaction handler. Trigger a compaction of the chain state to regain
/// storage space.
/// POST /v1/chain/compact
pub struct ChainCompactHandler {
	pub chain: Weak<mwc_chain::Chain>,
}

impl ChainCompactHandler {
	pub fn compact_chain(&self) -> Result<(), Error> {
		w(&self.chain)?
			.compact()
			.map_err(|e| Error::Internal(format!("compact chain error {}", e)))
	}
}

impl Handler for ChainCompactHandler {
	fn post(&self, _req: Request<Bytes>) -> ResponseFuture {
		match w_fut!(&self.chain).compact() {
			Ok(_) => response(StatusCode::OK, "{}"),
			Err(e) => response(
				StatusCode::INTERNAL_SERVER_ERROR,
				format!("chain compact failed: {}", e),
			),
		}
	}
}

// Supports retrieval of multiple outputs in a single request -
// GET /v1/chain/outputs/byids?id=xxx,yyy,zzz
// GET /v1/chain/outputs/byids?id=xxx&id=yyy&id=zzz
// GET /v1/chain/outputs/byheight?start_height=101&end_height=200
pub struct OutputHandler {
	pub chain: Weak<mwc_chain::Chain>,
}

impl OutputHandler {
	pub fn get_outputs_v2(
		&self,
		secp: &Secp256k1,
		commits: Option<Vec<String>>,
		start_height: Option<u64>,
		end_height: Option<u64>,
		include_proof: Option<bool>,
		include_merkle_proof: Option<bool>,
	) -> Result<Vec<OutputPrintable>, Error> {
		let mut outputs: Vec<OutputPrintable> = vec![];
		if let Some(commits) = commits {
			// First check the commits length
			for commit in &commits {
				if commit.len() != 66 {
					return Err(Error::RequestError(format!(
						"invalid commit length for {}, expected length 66",
						commit
					)));
				}
			}
			for commit in commits {
				match get_output_v2(
					secp,
					&self.chain,
					&commit,
					include_proof.unwrap_or(false),
					include_merkle_proof.unwrap_or(false),
				) {
					Ok(Some((output, _))) => outputs.push(output),
					Ok(None) => {
						// Ignore outputs that are not found
					}
					Err(e) => {
						error!(
							"Failure to get output for commitment {} with error {}",
							commit, e
						);
						return Err(e);
					}
				};
			}
		}
		// cannot chain to let Some() for now  see https://github.com/rust-lang/rust/issues/53667
		if let Some(start_height) = start_height {
			if let Some(end_height) = end_height {
				let block_output_batch = self.outputs_block_batch_v2(
					secp,
					start_height,
					end_height,
					include_proof.unwrap_or(false),
					include_merkle_proof.unwrap_or(false),
				)?;
				outputs = [&outputs[..], &block_output_batch[..]].concat();
			}
		}
		Ok(outputs)
	}

	// allows traversal of utxo set
	pub fn get_unspent_outputs(
		&self,
		secp: &Secp256k1,
		start_index: u64,
		end_index: Option<u64>,
		mut max: u64,
		include_proof: Option<bool>,
	) -> Result<OutputListing, Error> {
		//set a limit here
		if max > 10_000 {
			max = 10_000;
		}
		let chain = w(&self.chain)?;
		let outputs = chain
			.unspent_outputs_by_pmmr_index(start_index, max, end_index)
			.map_err(|e| {
				Error::NotFound(format!(
					"Unspent outputs for PMMR {}-{:?}, {}",
					start_index, end_index, e
				))
			})?;
		let out = OutputListing {
			last_retrieved_index: outputs.0,
			highest_index: outputs.1,
			outputs: outputs
				.2
				.iter()
				.map(|x| {
					OutputPrintable::from_output(
						secp,
						x,
						&chain,
						None,
						include_proof.unwrap_or(false),
						false,
					)
				})
				.collect::<Result<Vec<_>, _>>()
				.map_err(|e| Error::Internal(format!("chain error, {}", e)))?,
		};
		Ok(out)
	}

	fn outputs_by_ids(&self, req: &Request<Bytes>) -> Result<Vec<Output>, Error> {
		let mut commitments: Vec<String> = vec![];

		let query = must_get_query!(req);
		let params = QueryParams::from(query);
		params.process_multival_param("id", |id| {
			commitments.push(id.to_owned());
			Ok::<(), Error>(())
		})?;

		let mut outputs: Vec<Output> = vec![];
		for x in commitments {
			match get_output(&self.chain, &x) {
				Ok(Some((output, _))) => outputs.push(output),
				Ok(None) => {
					// Ignore outputs that are not found
				}
				Err(e) => {
					error!(
						"Failure to get output for commitment {} with error {}",
						x, e
					);
					return Err(e);
				}
			};
		}
		Ok(outputs)
	}

	fn outputs_at_height(
		&self,
		secp: &Secp256k1,
		block_height: u64,
		commitments: Vec<Commitment>,
		include_proof: bool,
	) -> Result<BlockOutputs, Error> {
		let header = w(&self.chain)?
			.get_header_by_height(block_height)
			.map_err(|e| Error::NotFound(format!("Header at height {}, {}", block_height, e)))?;

		// TODO - possible to compact away blocks we care about
		// in the period between accepting the block and refreshing the wallet
		let chain = w(&self.chain)?;
		let block = chain
			.get_block(
				&header
					.hash()
					.map_err(|e| Error::Internal(format!("Header build hash error, {}", e)))?,
			)
			.map_err(|e| {
				Error::NotFound(format!(
					"Block at height {} for hash {}, {}",
					block_height,
					header.hash().unwrap_or(Hash::default()),
					e
				))
			})?;
		let outputs = block
			.outputs()
			.iter()
			.filter(|output| commitments.is_empty() || commitments.contains(&output.commitment()))
			.map(|output| {
				OutputPrintable::from_output(
					secp,
					output,
					&chain,
					Some(&header),
					include_proof,
					true,
				)
			})
			.collect::<Result<Vec<_>, _>>()
			.map_err(|e| Error::Internal(format!("chain read outputs from block error, {}", e)))?;

		Ok(BlockOutputs {
			header: BlockHeaderDifficultyInfo::from_header(&header),
			outputs: outputs,
		})
	}

	fn outputs_at_height_v2(
		&self,
		secp: &Secp256k1,
		block_height: u64,
		commitments: Vec<Commitment>,
		include_rproof: bool,
		include_merkle_proof: bool,
	) -> Result<Vec<OutputPrintable>, Error> {
		let header = w(&self.chain)?
			.get_header_by_height(block_height)
			.map_err(|e| Error::NotFound(format!("Header at height {}, {}", block_height, e)))?;

		// TODO - possible to compact away blocks we care about
		// in the period between accepting the block and refreshing the wallet
		let chain = w(&self.chain)?;
		let block = chain
			.get_block(
				&header
					.hash()
					.map_err(|e| Error::Internal(format!("Header build hash error, {}", e)))?,
			)
			.map_err(|e| {
				Error::NotFound(format!(
					"Block at height {} for hash {}, {}",
					block_height,
					header.hash().unwrap_or(Hash::default()),
					e
				))
			})?;
		let outputs = block
			.outputs()
			.iter()
			.filter(|output| commitments.is_empty() || commitments.contains(&output.commitment()))
			.map(|output| {
				OutputPrintable::from_output(
					secp,
					output,
					&chain,
					Some(&header),
					include_rproof,
					include_merkle_proof,
				)
			})
			.collect::<Result<Vec<_>, _>>()
			.map_err(|e| Error::Internal(format!("chain read outputs from block error, {}", e)))?;

		Ok(outputs)
	}

	// returns outputs for a specified range of blocks
	fn outputs_block_batch(
		&self,
		secp: &Secp256k1,
		req: &Request<Bytes>,
	) -> Result<Vec<BlockOutputs>, Error> {
		let mut commitments: Vec<Commitment> = vec![];

		let query = must_get_query!(req);
		let params = QueryParams::from(query);
		params.process_multival_param("id", |id| {
			let x = mwc_util::from_hex(id)
				.map_err(|e| Error::RequestError(format!("Invalid block id {}, {}", id, e)))?;
			commitments.push(Commitment::from_vec(x)?);
			Ok::<(), Error>(())
		})?;
		let start_height = parse_param!(params, "start_height", 1);
		let end_height = parse_param!(params, "end_height", 1);
		let include_rp = params.get("include_rp").is_some();

		debug!(
			"outputs_block_batch: {}-{}, {:?}, {:?}",
			start_height, end_height, commitments, include_rp,
		);

		let mut return_vec = vec![];
		for i in (start_height..=end_height).rev() {
			if let Ok(res) = self.outputs_at_height(secp, i, commitments.clone(), include_rp) {
				if !res.outputs.is_empty() {
					return_vec.push(res);
				}
			}
		}

		Ok(return_vec)
	}

	// returns outputs for a specified range of blocks
	fn outputs_block_batch_v2(
		&self,
		secp: &Secp256k1,
		start_height: u64,
		end_height: u64,
		include_rproof: bool,
		include_merkle_proof: bool,
	) -> Result<Vec<OutputPrintable>, Error> {
		let commitments: Vec<Commitment> = vec![];

		debug!(
			"outputs_block_batch: {}-{}, {}, {}",
			start_height, end_height, include_rproof, include_merkle_proof,
		);

		let mut return_vec: Vec<OutputPrintable> = vec![];
		for i in (start_height..=end_height).rev() {
			if let Ok(res) = self.outputs_at_height_v2(
				secp,
				i,
				commitments.clone(),
				include_rproof,
				include_merkle_proof,
			) {
				if !res.is_empty() {
					return_vec = [&return_vec[..], &res[..]].concat();
				}
			}
		}

		Ok(return_vec)
	}
}

impl Handler for OutputHandler {
	fn get(&self, req: Request<Bytes>) -> ResponseFuture {
		let secp = match Secp256k1::with_caps(ContextFlag::VerifyOnly) {
			Ok(s) => s,
			Err(e) => {
				return response(
					StatusCode::INTERNAL_SERVER_ERROR,
					format!("failed to create secp instance: {}", e),
				)
			}
		};

		match right_path_element!(req) {
			"byids" => result_to_response(self.outputs_by_ids(&req)),
			"byheight" => result_to_response(self.outputs_block_batch(&secp, &req)),
			_ => response(StatusCode::BAD_REQUEST, ""),
		}
	}
}

/// Kernel handler, search for a kernel by excess commitment
/// GET /v1/chain/kernels/XXX?min_height=YYY&max_height=ZZZ
/// The `min_height` and `max_height` parameters are optional
pub struct KernelHandler {
	pub chain: Weak<mwc_chain::Chain>,
}

impl KernelHandler {
	fn get_kernel(&self, req: Request<Bytes>) -> Result<Option<LocatedTxKernel>, Error> {
		let excess_s = req
			.uri()
			.path()
			.trim_end_matches('/')
			.rsplit('/')
			.next()
			.ok_or_else(|| Error::RequestError("missing excess".into()))?;
		let excess_v = mwc_util::from_hex(excess_s)
			.map_err(|e| Error::RequestError(format!("invalid excess hex {}, {}", excess_s, e)))?;
		if excess_v.len() != 33 {
			return Err(Error::RequestError(format!(
				"invalid excess {}, get length {}, expected 33",
				excess_s,
				excess_v.len()
			)));
		}
		let excess = Commitment::from_vec(excess_v)?;

		let chain = w(&self.chain)?;

		let mut min_height: Option<u64> = None;
		let mut max_height: Option<u64> = None;

		// Check query parameters for minimum and maximum search height
		if let Some(q) = req.uri().query() {
			let params = QueryParams::from(q);
			if let Some(hs) = params.get("min_height") {
				let h = hs.parse().map_err(|e| {
					Error::RequestError(format!(
						"invalid parameter 'min_height' value {}, {}",
						hs, e
					))
				})?;
				// Default is genesis
				min_height = if h == 0 { None } else { Some(h) };
			}
			if let Some(hs) = params.get("max_height") {
				let h = hs.parse().map_err(|e| {
					Error::RequestError(format!(
						"invalid parameter 'max_height' value {}, {}",
						hs, e
					))
				})?;
				// Default is current head
				let head_height = chain
					.head()
					.map_err(|e| Error::Internal(format!("Unable to get a chain head, {}", e)))?
					.height;
				max_height = if h >= head_height { None } else { Some(h) };
			}
		}

		let kernel = chain
			.get_kernel_height(&excess, min_height, max_height)
			.map_err(|e| {
				Error::Internal(format!(
					"Unable to get a height for the excess {}, {}",
					excess_s, e
				))
			})?
			.map(|(tx_kernel, height, mmr_index)| LocatedTxKernel {
				tx_kernel,
				height,
				mmr_index,
			});
		Ok(kernel)
	}

	pub fn get_kernel_v2(
		&self,
		excess_s: String,
		min_height: Option<u64>,
		max_height: Option<u64>,
	) -> Result<LocatedTxKernel, Error> {
		let excess = mwc_util::from_hex(&excess_s)
			.map_err(|e| Error::RequestError(format!("invalid excess hex {}, {}", excess_s, e)))?;
		if excess.len() != 33 {
			return Err(Error::RequestError(format!(
				"invalid excess {}, get length {}, expected 33",
				excess_s,
				excess.len()
			)));
		}
		let excess = Commitment::from_vec(excess)?;

		let chain = w(&self.chain)?;
		let kernel = chain
			.get_kernel_height(&excess, min_height, max_height)
			.map_err(|e| {
				Error::Internal(format!(
					"Unable to get a height for excess {}, {}",
					excess_s, e
				))
			})?
			.map(|(tx_kernel, height, mmr_index)| LocatedTxKernel {
				tx_kernel,
				height,
				mmr_index,
			});
		kernel.ok_or_else(|| Error::NotFound(format!("kernel value for excess {}", excess_s)))
	}
}

impl Handler for KernelHandler {
	fn get(&self, req: Request<Bytes>) -> ResponseFuture {
		result_to_response(self.get_kernel(req))
	}
}
