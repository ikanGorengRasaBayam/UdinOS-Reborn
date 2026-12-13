// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

pub(crate) use udin_storage::{BlockDevice, BlockError, PartitionSliceDevice};

pub(crate) mod virtio_blk;

pub mod gpt {
    pub use udin_storage::gpt::*;
}

#[allow(unused_imports)]
pub mod udinfs {
    pub use udin_storage::udinfs::*;
}
