//! Pinned Hugging Face commit and SHA-256 file manifests for `tacet-rec` model bundles.
//!
//! Generated from `nchapman/tacet-recommender-v8.3` at immutable commit `6da3787257fc8a6c6605bf8ec32362d041a90624`.
//! Regenerate with `scripts/gen_bundle_manifest.py <repo> <revision>`.

pub const HF_REPO: &str = "nchapman/tacet-recommender-v8.3";
pub const HF_REVISION: &str = "6da3787257fc8a6c6605bf8ec32362d041a90624";

#[derive(Debug, Clone, Copy)]
pub struct BundleFileSpec {
    pub rel_path: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

pub const MINI_FILES: &[BundleFileSpec] = &[
    BundleFileSpec {
        rel_path: "model/acarec_audio.onnx",
        size: 11696675,
        sha256: "bd1eb19d545030127aefa5a603d5ed30c5a60f58bb8c4762fed53b5db012b797",
    },
    BundleFileSpec {
        rel_path: "model/acarec_meta.json",
        size: 2316,
        sha256: "c9b72563ead533c6cafe39b208f38fcb118213e85ea7e8c183fb71c624bb44c6",
    },
    BundleFileSpec {
        rel_path: "model/album_embeddings_nf4.npy",
        size: 20480128,
        sha256: "aba6984fa9f3a92309132b892c8e6bcdfc13750bd68d665c4cc344ab9c0112fb",
    },
    BundleFileSpec {
        rel_path: "model/album_ids.json",
        size: 3200000,
        sha256: "fc94829a094d843ee8b85d7c7e83cd0232eb6e837454322e38d0c1ed7c9675dc",
    },
    BundleFileSpec {
        rel_path: "model/album_lp_ids.json",
        size: 3200000,
        sha256: "fc94829a094d843ee8b85d7c7e83cd0232eb6e837454322e38d0c1ed7c9675dc",
    },
    BundleFileSpec {
        rel_path: "model/albums_lp_b1.usearch",
        size: 22112512,
        sha256: "62e11411617d62e48cc6fc4f4578cd01f11c38f7f0476f52bf979054eeabaaae",
    },
    BundleFileSpec {
        rel_path: "model/artist_embeddings_nf4.npy",
        size: 20480128,
        sha256: "0d5e21d9a9605f8222e4962bdde343e686e6c93288d243e4da646957043efff2",
    },
    BundleFileSpec {
        rel_path: "model/artist_graph.json",
        size: 4505584,
        sha256: "f2ce439b272a7d9a05d95cce817c2f16dea7978d0e05a1bb49a4ac3d52bd131d",
    },
    BundleFileSpec {
        rel_path: "model/artist_ids.json",
        size: 3200000,
        sha256: "15e1b64fa56aabcf19d9a7f82637686b6f759d20e3a551556f82dd0d639165e1",
    },
    BundleFileSpec {
        rel_path: "model/artists_b1.usearch",
        size: 22112512,
        sha256: "1f520c136045c35eef0d9e490a3d3dc919607caa07a17ab23f0ef67324a3967d",
    },
    BundleFileSpec {
        rel_path: "model/genre_embeddings.npy",
        size: 1798272,
        sha256: "30a08ea5fbb97c7afed17c59ee51ca39c6cbf91ca39eb83a43ad060521f65b19",
    },
    BundleFileSpec {
        rel_path: "model/genre_ids.json",
        size: 12766,
        sha256: "1e431274d46e27fc26d036794df69b12de68abefc8cae17826c5f2b7a2082711",
    },
    BundleFileSpec {
        rel_path: "model/metadata.sqlite",
        size: 241610752,
        sha256: "49310464147720ce5a9afb3003447aa288c01481cecc46853258239ed104b080",
    },
    BundleFileSpec {
        rel_path: "model/model_meta.json",
        size: 549,
        sha256: "f7527a5e017b445930b3709c07f58595f8f0a18f15f332b208685276f30546ca",
    },
    BundleFileSpec {
        rel_path: "model/rht_signs.npy",
        size: 2176,
        sha256: "fa76f9d6e85a463bb8138d6a076721f008b2750fcc93e6d33c8dfeb4868182a9",
    },
    BundleFileSpec {
        rel_path: "model/tokenizer/tokenizer.json",
        size: 17082735,
        sha256: "6040ba36e3e2f7b2fa6ae076b69d024a08666bea4c345105a32e542900fcc7e7",
    },
    BundleFileSpec {
        rel_path: "model/tokenizer/tokenizer_config.json",
        size: 408,
        sha256: "33b75086cc783ee5d78cab4dae0762d9cab1c40a8e0feb6e65d60c8d69a6afc1",
    },
    BundleFileSpec {
        rel_path: "model/track_embeddings_nf4.npy",
        size: 25600128,
        sha256: "d293ac36213a5c06d8ba7dd1dd4e3f3158d2f6247f604251a2502ff0af46154e",
    },
    BundleFileSpec {
        rel_path: "model/track_ids.json",
        size: 4000000,
        sha256: "4780033bc436137bbc04b770539516bb1d725c0e3e07545f4568b8da2f5d0e2d",
    },
    BundleFileSpec {
        rel_path: "model/tracks_b1.usearch",
        size: 27644812,
        sha256: "3fcf75ddb9e317770888355655ac735b219f77632d2c6dd3934693deea8a6fdb",
    },
    BundleFileSpec {
        rel_path: "model/vibe_encoder_int8.onnx",
        size: 118170253,
        sha256: "5951130e267c215466e88e275a2a752301057981179357b256478c2497538405",
    },
    BundleFileSpec {
        rel_path: "model/vibe_head.onnx",
        size: 5175156,
        sha256: "b0930457177ae6d81c85a20b26d9d3c7ec5da73659239e94f0db2b92580bf6fe",
    },
];

pub const LITE_FILES: &[BundleFileSpec] = &[
    BundleFileSpec {
        rel_path: "model/acarec_audio.onnx",
        size: 11696675,
        sha256: "bd1eb19d545030127aefa5a603d5ed30c5a60f58bb8c4762fed53b5db012b797",
    },
    BundleFileSpec {
        rel_path: "model/acarec_meta.json",
        size: 2316,
        sha256: "c9b72563ead533c6cafe39b208f38fcb118213e85ea7e8c183fb71c624bb44c6",
    },
    BundleFileSpec {
        rel_path: "model/album_embeddings_nf4.npy",
        size: 38400128,
        sha256: "404fd0f89b9787c1e7565034bc3e1b61caabd27897c5384c70a377c863888961",
    },
    BundleFileSpec {
        rel_path: "model/album_ids.json",
        size: 6000000,
        sha256: "f5c060eb3905e0d2ef8b7a82eb7d6c8cf5055a4e711551898d24f74be86641d0",
    },
    BundleFileSpec {
        rel_path: "model/album_lp_ids.json",
        size: 6000000,
        sha256: "f5c060eb3905e0d2ef8b7a82eb7d6c8cf5055a4e711551898d24f74be86641d0",
    },
    BundleFileSpec {
        rel_path: "model/albums_lp_b1.usearch",
        size: 41463212,
        sha256: "08510ecc03ec67fdb4ebdaf7b9d3176e4bf7104c00449f537ac5f34bcdb60f20",
    },
    BundleFileSpec {
        rel_path: "model/artist_embeddings_nf4.npy",
        size: 46599552,
        sha256: "b3df18a1845f2417a05333bf1b5de403e56285ce49a181981bd4e0133ca35051",
    },
    BundleFileSpec {
        rel_path: "model/artist_graph.json",
        size: 4505584,
        sha256: "f2ce439b272a7d9a05d95cce817c2f16dea7978d0e05a1bb49a4ac3d52bd131d",
    },
    BundleFileSpec {
        rel_path: "model/artist_ids.json",
        size: 7281160,
        sha256: "31a596af38276b05b25acb247b47aed06e881f082db255035c0462f460d3bfff",
    },
    BundleFileSpec {
        rel_path: "model/artists_b1.usearch",
        size: 50313000,
        sha256: "94368d4a57593a69b2a13f11cbd7a916cdd98468271658171ba9759191c9a3dd",
    },
    BundleFileSpec {
        rel_path: "model/genre_embeddings.npy",
        size: 1798272,
        sha256: "30a08ea5fbb97c7afed17c59ee51ca39c6cbf91ca39eb83a43ad060521f65b19",
    },
    BundleFileSpec {
        rel_path: "model/genre_ids.json",
        size: 12766,
        sha256: "1e431274d46e27fc26d036794df69b12de68abefc8cae17826c5f2b7a2082711",
    },
    BundleFileSpec {
        rel_path: "model/metadata.sqlite",
        size: 498126848,
        sha256: "2a8f7c566b8560038ac80c4ea29579e954a7c558ccd8276d52f4cf942a0c09d1",
    },
    BundleFileSpec {
        rel_path: "model/model_meta.json",
        size: 552,
        sha256: "96f707ab39ec20434590649534c9e7970953471a754cbbe895055fb49c2e8f67",
    },
    BundleFileSpec {
        rel_path: "model/rht_signs.npy",
        size: 2176,
        sha256: "fa76f9d6e85a463bb8138d6a076721f008b2750fcc93e6d33c8dfeb4868182a9",
    },
    BundleFileSpec {
        rel_path: "model/tokenizer/tokenizer.json",
        size: 17082735,
        sha256: "6040ba36e3e2f7b2fa6ae076b69d024a08666bea4c345105a32e542900fcc7e7",
    },
    BundleFileSpec {
        rel_path: "model/tokenizer/tokenizer_config.json",
        size: 408,
        sha256: "33b75086cc783ee5d78cab4dae0762d9cab1c40a8e0feb6e65d60c8d69a6afc1",
    },
    BundleFileSpec {
        rel_path: "model/track_embeddings_nf4.npy",
        size: 102400128,
        sha256: "0d020ce36e9e36c07438b07324754a29085082eca5b417eb34f3344aa06b5dbd",
    },
    BundleFileSpec {
        rel_path: "model/track_ids.json",
        size: 16000000,
        sha256: "46934ec5a0d7fda5e98b52380364ab50f71f046f71a8bb18e3e927116886f821",
    },
    BundleFileSpec {
        rel_path: "model/tracks_b1.usearch",
        size: 110556812,
        sha256: "6727caf8dc63b56e63e0b5e841106a93d8d7bb48c798de85028cc1373c45d786",
    },
    BundleFileSpec {
        rel_path: "model/vibe_encoder_int8.onnx",
        size: 118170253,
        sha256: "5951130e267c215466e88e275a2a752301057981179357b256478c2497538405",
    },
    BundleFileSpec {
        rel_path: "model/vibe_head.onnx",
        size: 5175156,
        sha256: "b0930457177ae6d81c85a20b26d9d3c7ec5da73659239e94f0db2b92580bf6fe",
    },
];

pub const FULL_FILES: &[BundleFileSpec] = &[
    BundleFileSpec {
        rel_path: "model/acarec_audio.onnx",
        size: 11696675,
        sha256: "bd1eb19d545030127aefa5a603d5ed30c5a60f58bb8c4762fed53b5db012b797",
    },
    BundleFileSpec {
        rel_path: "model/acarec_meta.json",
        size: 2316,
        sha256: "c9b72563ead533c6cafe39b208f38fcb118213e85ea7e8c183fb71c624bb44c6",
    },
    BundleFileSpec {
        rel_path: "model/album_embeddings_i8.npy",
        size: 256196736,
        sha256: "7d605fec643a9b87ce25821cf86d98e974087e8f410e91b40d684f07d2635dee",
    },
    BundleFileSpec {
        rel_path: "model/album_ids.json",
        size: 20015360,
        sha256: "a121801f7a8d87dfc4c645fa85d02ea6b05802bd53ebd091158adab3ea041618",
    },
    BundleFileSpec {
        rel_path: "model/album_lp_ids.json",
        size: 12850800,
        sha256: "cb25eda4d28327cb74b181fb484b937876af1b8772f941e387a2ab27a342a34e",
    },
    BundleFileSpec {
        rel_path: "model/album_scales.npy",
        size: 1000896,
        sha256: "14e22acf599561ea67bbcafc49d9c608b218dd58606dd0aaf9a5073558501dd0",
    },
    BundleFileSpec {
        rel_path: "model/albums_lp_b1.usearch",
        size: 88791352,
        sha256: "62073b88a85f051defd06bcbfd3ecf2c37eb8abc35ee4c43e7a8a83bc0afb0d5",
    },
    BundleFileSpec {
        rel_path: "model/artist_embeddings_i8.npy",
        size: 93198976,
        sha256: "82178eabc1f73ffff20eae71f93b05d803be54016b3d8bed68fc217001061d3c",
    },
    BundleFileSpec {
        rel_path: "model/artist_graph.json",
        size: 4505584,
        sha256: "f2ce439b272a7d9a05d95cce817c2f16dea7978d0e05a1bb49a4ac3d52bd131d",
    },
    BundleFileSpec {
        rel_path: "model/artist_ids.json",
        size: 7281160,
        sha256: "31a596af38276b05b25acb247b47aed06e881f082db255035c0462f460d3bfff",
    },
    BundleFileSpec {
        rel_path: "model/artist_scales.npy",
        size: 364186,
        sha256: "fe00fc7eb35f04192d45dfe3fb16fc669f370e2b1a48ae1f8b7d55a239e2f953",
    },
    BundleFileSpec {
        rel_path: "model/artists_b1.usearch",
        size: 50313000,
        sha256: "335389b17f8d113830bbeb52fd574071f3c2d5bc7ac0c24db8b7e87000a6b1af",
    },
    BundleFileSpec {
        rel_path: "model/genre_embeddings.npy",
        size: 1798272,
        sha256: "30a08ea5fbb97c7afed17c59ee51ca39c6cbf91ca39eb83a43ad060521f65b19",
    },
    BundleFileSpec {
        rel_path: "model/genre_ids.json",
        size: 12766,
        sha256: "1e431274d46e27fc26d036794df69b12de68abefc8cae17826c5f2b7a2082711",
    },
    BundleFileSpec {
        rel_path: "model/metadata.sqlite",
        size: 1324109824,
        sha256: "7ca15d752c5ee66708945ebb02acdc8ed32cc27e696b76d75f8663adc3e2b8e0",
    },
    BundleFileSpec {
        rel_path: "model/model_meta.json",
        size: 548,
        sha256: "439e9efa7f9f35c40ab5ac4a9e2400b61879f1b2a3b711537a01ad1f0f2ec95c",
    },
    BundleFileSpec {
        rel_path: "model/rht_signs.npy",
        size: 2176,
        sha256: "fa76f9d6e85a463bb8138d6a076721f008b2750fcc93e6d33c8dfeb4868182a9",
    },
    BundleFileSpec {
        rel_path: "model/tokenizer/tokenizer.json",
        size: 17082735,
        sha256: "6040ba36e3e2f7b2fa6ae076b69d024a08666bea4c345105a32e542900fcc7e7",
    },
    BundleFileSpec {
        rel_path: "model/tokenizer/tokenizer_config.json",
        size: 408,
        sha256: "33b75086cc783ee5d78cab4dae0762d9cab1c40a8e0feb6e65d60c8d69a6afc1",
    },
    BundleFileSpec {
        rel_path: "model/track_embeddings_i8.npy",
        size: 860300928,
        sha256: "f527f7063cdb58a89906cbf12d34cd75d48c2da550e597f2b3438e1e821e8f11",
    },
    BundleFileSpec {
        rel_path: "model/track_ids.json",
        size: 67211000,
        sha256: "f1a61e14a6c14697fc464bfe5d1767ad1be41f027d28ed2d1347459a975cd0d2",
    },
    BundleFileSpec {
        rel_path: "model/track_scales.npy",
        size: 3360678,
        sha256: "609b29987bb619ae26687593f27974aa92314eff0e895bf59e39c880dee02a27",
    },
    BundleFileSpec {
        rel_path: "model/tracks_b1.usearch",
        size: 464399312,
        sha256: "e6bb8c7e2af690d45ca9965d9093571bb12b81d642ea435130977d30038b0eec",
    },
    BundleFileSpec {
        rel_path: "model/vibe_encoder_int8.onnx",
        size: 118170253,
        sha256: "5951130e267c215466e88e275a2a752301057981179357b256478c2497538405",
    },
    BundleFileSpec {
        rel_path: "model/vibe_head.onnx",
        size: 5175156,
        sha256: "b0930457177ae6d81c85a20b26d9d3c7ec5da73659239e94f0db2b92580bf6fe",
    },
];
