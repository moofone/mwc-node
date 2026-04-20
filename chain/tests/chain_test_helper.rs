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

use mwc_chain::types::NoopAdapter;
use mwc_chain::types::Options;
use mwc_chain::Chain;
use mwc_core::consensus::HeaderDifficultyInfo;
use mwc_core::core::hash::Hashed;
use mwc_core::core::Block;
use mwc_core::genesis;
use mwc_core::global::ChainTypes;
use mwc_core::libtx::{self, reward};
use mwc_core::{consensus, global, pow};
use mwc_crates::chrono::Duration;
use mwc_crates::secp::{ContextFlag, Secp256k1};
use mwc_keychain::{ExtKeychainPath, Keychain};
use std::collections::{HashSet, VecDeque};
use std::fs;
use std::sync::Arc;

#[allow(dead_code)]
#[cfg(test)]
pub fn clean_output_dir(dir_name: &str) {
	let _ = fs::remove_dir_all(dir_name);
}

pub fn init_chain(secp: &Secp256k1, dir_name: &str, genesis: Block) -> Chain {
	Chain::init(
		&secp,
		0,
		dir_name.to_string(),
		Arc::new(NoopAdapter {}),
		genesis,
		pow::verify_size,
		false,
		HashSet::new(),
	)
	.unwrap()
}

/// Build genesis block with reward (non-empty, like we have in mainnet).
pub fn genesis_block<K>(secp: &mut Secp256k1, keychain: &K) -> Block
where
	K: Keychain,
{
	let key_id = mwc_keychain::ExtKeychain::derive_key_id(0, 1, 0, 0, 0).unwrap();
	let reward = reward::output(
		0,
		keychain,
		&libtx::ProofBuilder::new(secp, keychain).unwrap(),
		&key_id,
		0,
		false,
		0, // at MWC genesys block has to has height 0, mwc it tolerant to that.
		secp,
	)
	.unwrap();

	genesis::genesis_dev(0).with_reward(reward.0, reward.1)
}

/// Mine a chain of specified length to assist with automated tests.
/// Probably a good idea to call clean_output_dir at the beginning and end of each test.
#[allow(dead_code)]
pub fn mine_chain(dir_name: &str, chain_length: u64) -> Chain {
	global::set_local_chain_type(ChainTypes::AutomatedTesting);
	global::set_local_nrd_enabled(false);
	let mut secp = Secp256k1::with_caps(ContextFlag::Commit).unwrap();
	let keychain = mwc_keychain::ExtKeychain::from_random_seed(&secp, false).unwrap();
	let genesis = genesis_block(&mut secp, &keychain);
	let mut chain = init_chain(&secp, dir_name, genesis.clone());
	mine_some_on_top(&mut secp, &mut chain, chain_length, &keychain);
	chain
}

#[allow(dead_code)]
fn mine_some_on_top<K>(secp: &mut Secp256k1, chain: &mut Chain, chain_length: u64, keychain: &K)
where
	K: Keychain,
{
	let mut cache_values: VecDeque<HeaderDifficultyInfo> = VecDeque::new();
	for n in 1..chain_length {
		let prev = chain.head_header().unwrap();
		let next_header_info = consensus::next_difficulty(
			0,
			prev.height + 1,
			chain.difficulty_iter().unwrap(),
			&mut cache_values,
		);
		let pk = ExtKeychainPath::new(1, n as u32, 0, 0, 0)
			.to_identifier()
			.unwrap();
		let reward = libtx::reward::output(
			0,
			keychain,
			&libtx::ProofBuilder::new(secp, keychain).unwrap(),
			&pk,
			0,
			false,
			n,
			secp,
		)
		.unwrap();
		let mut b = Block::new(0, &prev, &[], next_header_info.difficulty, reward, secp).unwrap();
		b.header.timestamp = prev.timestamp + Duration::seconds(60);
		b.header.pow.secondary_scaling = next_header_info.secondary_scaling;

		chain.set_txhashset_roots(secp, &mut b).unwrap();

		let edge_bits = global::min_edge_bits(0);
		b.header.pow.proof.edge_bits = edge_bits;
		pow::pow_size(
			0,
			&mut b.header,
			next_header_info.difficulty,
			global::proofsize(0),
			edge_bits,
		)
		.unwrap();

		let bhash = b.hash().unwrap();
		chain.process_block(secp, b, Options::MINE).unwrap();

		// checking our new head
		let head = chain.head().unwrap();
		assert_eq!(head.height, n);
		assert_eq!(head.last_block_h, bhash);

		// now check the block_header of the head
		let header = chain.head_header().unwrap();
		assert_eq!(header.height, n);
		assert_eq!(header.hash().unwrap(), bhash);

		// now check the block itself
		let block = chain.get_block(&header.hash().unwrap()).unwrap();
		assert_eq!(block.header.height, n);
		assert_eq!(block.hash().unwrap(), bhash);
		assert_eq!(block.outputs().len(), 1);

		// now check the block height index
		let header_by_height = chain.get_header_by_height(n).unwrap();
		assert_eq!(header_by_height.hash().unwrap(), bhash);

		chain.validate(secp, false).unwrap();
	}
}
