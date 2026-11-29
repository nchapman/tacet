//! Pinned Hugging Face commit and SHA-256 file manifests for `tacet-rec` model bundles.
//!
//! Generated from `nchapman/tacet-recommender-v8.2` at immutable commit `012a978febfa982ec883040f608d83e70a85b934`.

pub const HF_REPO: &str = "nchapman/tacet-recommender-v8.2";
pub const HF_REVISION: &str = "012a978febfa982ec883040f608d83e70a85b934";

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
        size: 12800128,
        sha256: "37d81daae1546b87f75206c1d7d1037d01868f26b12e0b98c7066f320900d00e",
    },
    BundleFileSpec {
        rel_path: "model/album_ids.json",
        size: 2000000,
        sha256: "da16e18e742121a36336fe0b1049eaf1d2d78a6815dcad1ec11c7dfe7523f5e9",
    },
    BundleFileSpec {
        rel_path: "model/album_lp_ids.json",
        size: 2000000,
        sha256: "da16e18e742121a36336fe0b1049eaf1d2d78a6815dcad1ec11c7dfe7523f5e9",
    },
    BundleFileSpec {
        rel_path: "model/albums_lp_b1.usearch",
        size: 13820412,
        sha256: "416aa9a698b96c28a6dd62e8432b6e3049e4cdd289de269bdfdd5e62f9bfe778",
    },
    BundleFileSpec {
        rel_path: "model/artist_embeddings_nf4.npy",
        size: 15360128,
        sha256: "901c235f8ae5c577e6e961e681573b73dd4d9fe3e0428791161a19b06c102523",
    },
    BundleFileSpec {
        rel_path: "model/artist_graph.json",
        size: 4505584,
        sha256: "f2ce439b272a7d9a05d95cce817c2f16dea7978d0e05a1bb49a4ac3d52bd131d",
    },
    BundleFileSpec {
        rel_path: "model/artist_ids.json",
        size: 2400000,
        sha256: "2da85ba57201679893837f74145cca3e6f18480d70dd46ca3bee7e4b8e4108e0",
    },
    BundleFileSpec {
        rel_path: "model/artists_b1.usearch",
        size: 16582612,
        sha256: "386ab6dd64bc833d2bb4d735638a2fc04df6b499a365168a29e1ba67fec2b798",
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
        size: 219316224,
        sha256: "ed6c38d908ad09aba7b4e0fd0a9d72c8744a4c647c9a15c918adee181ed21ddd",
    },
    BundleFileSpec {
        rel_path: "model/model_meta.json",
        size: 579,
        sha256: "3ed1bb72bf7f850d14d3f4cef1cc5ca15a585580f932b434cb6105d2f7f920e1",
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
        sha256: "ef2efebb1f331253132664dfb09dbf9771dde397ceff4a46bf322dd463fe4da3",
    },
    BundleFileSpec {
        rel_path: "model/track_ids.json",
        size: 4000000,
        sha256: "c29c5e3334baa57673db9a021d9b471dc26e3dc559049cb2ba72d00c32331bf2",
    },
    BundleFileSpec {
        rel_path: "model/tracks_b1.usearch",
        size: 27644812,
        sha256: "9a364b6003ce1fa1149fe658cd5dde1b75d2a6dc4d81cabd392f61b52b14e2d3",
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
        sha256: "6dea0f1f157f1618b40ad4b0cd70cbc609d6f07416eea0a2389dda925b2ceebe",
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
        sha256: "28a8cda75b51dac375ad48a30bf6128c342586b4cd76dcc0ea42fc5bcb0530d9",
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
        size: 526921728,
        sha256: "3b4134bfd7c1f282018edec39a9c23b8bded8614dd1316e7fb8db2a84fb847ed",
    },
    BundleFileSpec {
        rel_path: "model/model_meta.json",
        size: 582,
        sha256: "49e3752f704d0a783b7d9479ae0d87a9b87f5e403996e56b28a042763d4e927b",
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
        sha256: "9334fed6468ec94e1b9a1b54acc58324de4b8a19394922fca796f6672bf70ecd",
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
        sha256: "799392a044c9038fce56805450fefe917230e06df6ab2cd3a2827a27a9b5c348",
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
        sha256: "2d91f384a719eef41eb30b6d49ce52d8808c38fc1c6fc19ea44a40871e52a46b",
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
        size: 1443344384,
        sha256: "a9bf496b352eb949ea2a2b72f0f6d559c10b7b609fecbf2a45effa0867ea688b",
    },
    BundleFileSpec {
        rel_path: "model/model_meta.json",
        size: 578,
        sha256: "17233f484eda98865d242c3d4798a25df8032f47a98a2feff982ead6e8efff15",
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
        sha256: "c205874e3c63d8ef1dd202b88226ccf5da4096ada87544d86d3d1f30252e79ab",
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
