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

mod chain_test_helper;
use self::chain_test_helper::{clean_output_dir, init_chain, mine_chain};
use mwc_chain::Error;
use mwc_chain::Tip;
use mwc_core::core::hash::Hashed;
use mwc_crates::secp::{ContextFlag, Secp256k1};

#[test]
fn check_known() {
	let chain_dir = ".mwc.check_known";
	mwc_util::init_test_logger();
	clean_output_dir(chain_dir);
	let mut secp = Secp256k1::with_caps(ContextFlag::Commit).unwrap();

	// mine some blocks
	let (latest, genesis) = {
		let chain = mine_chain(chain_dir, 3);
		let genesis = chain
			.get_block(&chain.get_header_by_height(0).unwrap().hash().unwrap())
			.unwrap();
		let head = chain.head().unwrap();
		let latest = chain.get_block(&head.last_block_h).unwrap();
		(latest, genesis)
	};

	// attempt to reprocess latest block
	{
		let chain = init_chain(&secp, chain_dir, genesis.clone());
		let res = chain.process_block(&mut secp, latest.clone(), mwc_chain::Options::NONE);
		assert_eq!(
			res.unwrap_err(),
			Error::Unfit("duplicate block".to_string())
		);
	}

	// attempt to reprocess genesis block
	{
		let chain = init_chain(&secp, chain_dir, genesis.clone());
		let res = chain.process_block(&mut secp, genesis.clone(), mwc_chain::Options::NONE);
		assert_eq!(
			res.unwrap_err(),
			Error::Unfit("duplicate block".to_string())
		);
	}

	// reset chain head to earlier state
	{
		let chain = init_chain(&secp, chain_dir, genesis.clone());
		let store = chain.get_store_for_tests();
		let batch = store.batch_write().unwrap();
		let head_header = chain.head_header().unwrap();
		let prev = batch.get_previous_header(&head_header).unwrap();
		batch.save_body_head(&Tip::from_header(&prev)).unwrap();
		batch.commit().unwrap();
	}

	// reprocess latest block and check the updated head
	{
		let chain = init_chain(&secp, chain_dir, genesis.clone());
		let head = chain
			.process_block(&mut secp, latest.clone(), mwc_chain::Options::NONE)
			.unwrap();
		assert_eq!(head, Some(Tip::from_header(&latest.header)));
	}

	clean_output_dir(chain_dir);
}
