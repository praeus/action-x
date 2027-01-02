//! Where a model runs: on the graphics card if it has room, else on the processor.

use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::{list_llama_ggml_backend_devices, LlamaBackendDeviceType};

use super::local::llm_err;
use crate::Result;

/// Graphics memory needed beside the model file, for a context of 4096 tokens and for working
/// memory: about 1 GB with Qwen3.5 4B and 0.4 GB with 9B, plus some to spare.
const BESIDE_MODEL: u64 = 1_200_000_000;

/// More than any model has.
const ALL_LAYERS: u32 = 1000;

#[derive(Clone, Debug)]
pub struct GraphicsCard {
    index: usize,
    pub name: String,
    free: u64,
}

impl GraphicsCard {
    /// The card with the most free memory. There is none in builds without a feature
    /// such as `vulkan`. Graphics built into the processor do not count: they share its
    /// memory, and are hardly faster. The llama.cpp backend must have been started.
    pub fn find() -> Option<Self> {
        list_llama_ggml_backend_devices()
            .into_iter()
            .filter(|device| device.device_type == LlamaBackendDeviceType::Gpu)
            .map(|device| Self {
                index: device.index,
                name: device.description,
                free: device.memory_free as u64,
            })
            .max_by_key(|card| card.free)
    }

    /// Whether a model of so many bytes fits in what is free.
    pub fn has_room_for(&self, model: u64) -> bool {
        self.free >= model + BESIDE_MODEL
    }

    /// What is left after loading a model of so many bytes, for a larger context.
    pub fn spare(&self, model: u64) -> u64 {
        self.free.saturating_sub(model + BESIDE_MODEL)
    }
}

/// How to load a model with so many of its layers on the card; all of them if `None`.
/// Without a card everything stays on the processor, even if llama.cpp knows a device.
pub fn params(card: Option<&GraphicsCard>, layers: Option<u32>) -> Result<LlamaModelParams> {
    let layers = card.map_or(0, |_| layers.unwrap_or(ALL_LAYERS));
    let devices: Vec<usize> = card.iter().map(|card| card.index).collect();
    LlamaModelParams::default()
        .with_n_gpu_layers(layers)
        .with_devices(&devices)
        .map_err(llm_err)
}

/// Whether llama.cpp can run here at all. On 64-bit ARM Android it is built for
/// processors with these features (`GGML_CPU_ARM_ARCH` in .cargo/config.toml), and
/// without them the app would crash.
#[cfg(all(target_os = "android", target_arch = "aarch64"))]
pub fn check_processor() -> Result<()> {
    use std::arch::is_aarch64_feature_detected as has;
    if has!("dotprod") && has!("i8mm") {
        return Ok(());
    }
    Err(crate::Error::Llm("this phone's processor is too old for the language model".into()))
}

#[cfg(not(all(target_os = "android", target_arch = "aarch64")))]
pub fn check_processor() -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_needs_room_for_more_than_its_file() {
        let card = GraphicsCard { index: 0, name: "card".into(), free: 7_000_000_000 };
        assert!(card.has_room_for(5_700_000_000));
        assert!(!card.has_room_for(6_900_000_000));
        assert_eq!(card.spare(5_700_000_000), 100_000_000);
        assert_eq!(card.spare(6_900_000_000), 0);
    }
}
