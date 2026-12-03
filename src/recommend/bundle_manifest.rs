//! Pinned Hugging Face commit and SHA-256 file manifests for `tacet-rec` model bundles.
//!
//! Generated from `nchapman/tacet-recommender-0.8.4` at immutable commit `77bd184ef897928ef09316694ea6f0c0ca73dad3`.
//! Regenerate with `scripts/gen_bundle_manifest.py <repo> <revision>`.

pub const HF_REPO: &str = "nchapman/tacet-recommender-0.8.4";
pub const HF_REVISION: &str = "77bd184ef897928ef09316694ea6f0c0ca73dad3";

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
        sha256: "53d08e3f83405001edeeb5deea0ed63b30a29207ec0cd943104eb06c0db7443d",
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
        sha256: "3364f7436b5d58c21429dad4e333e7ac99194b025b421126e19eb463f71a0497",
    },
    BundleFileSpec {
        rel_path: "model/artist_embeddings_nf4.npy",
        size: 20480128,
        sha256: "ef1707b8d9fd750b1a308e121c785fa41290379bed9d4fb6e7c7022aee7217f2",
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
        sha256: "50e87295b6b92bd07f3a5f15bb4dd759ee5e770e5641dc451519ae8793c633be",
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
        size: 550,
        sha256: "5b29ed082e61c60829c8d0755fa723c94a6448d3895fa1eb45df8222b9923032",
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
        sha256: "24a65b53eb8ebcad76e7bf840d0111c112c474453c1a4664730fe7a85827d89e",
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
        sha256: "bcf8d1887e794a48592d9ef3856b261552a4c8c21b1a737c59f774d7489af231",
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
        sha256: "7894b6ad7db22b27380452f0e773fcf1484619a602310ff6e8399272158589d1",
    },
    BundleFileSpec {
        rel_path: "model/artist_embeddings_nf4.npy",
        size: 46599552,
        sha256: "eae1da1e534c9438556a87a50408acc7ca2ff2192d911253c20076c9d6500f3a",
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
        sha256: "ef3aa8a9dbc935f8a5f8a314abe40d68833ec03056af42cfac9d7955a2684509",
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
        size: 553,
        sha256: "acb84e4db493f7d5bc5cba40275a01df9dc94e34d2d6627112940544a232beaa",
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
        sha256: "f03e24499a8ba1cf8ae51a6cca3c768b65acf535b51793cf607a012ee9fa8ba6",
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
        sha256: "1ba40a283731ffd7a6fad367a07b3d0da1eefdb8f050c1bbc1869b72a200eb70",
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
        sha256: "ae3de7ee84fc68018f7dc486035437c947465f621694cab6ad1c870f19c4ac48",
    },
    BundleFileSpec {
        rel_path: "model/albums_lp_b1.usearch",
        size: 88791352,
        sha256: "3f0ad68589a39488ff3d1d3926b3148e98511f9bf234abf63f6c4cdcd460ddd5",
    },
    BundleFileSpec {
        rel_path: "model/artist_embeddings_i8.npy",
        size: 93198976,
        sha256: "6ce7cc16336cb6fda98ab3f39cd8f26546eaa200e6deb11be1f54edc8d8983e4",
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
        sha256: "b094c140f7b5e1f0036e74f26452dddcf1e22c2488a31cd26b4a370b5d961f6f",
    },
    BundleFileSpec {
        rel_path: "model/artists_b1.usearch",
        size: 50313000,
        sha256: "a355d800f3ec9596f956043ea595deb0148ca4b1474369b58f1f239f44dae748",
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
        size: 549,
        sha256: "9de19f4e70b05b1dd983725d32cac913313fb3898f1ccdfe6650607084925799",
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
        sha256: "6b7478bfb7dfbd08aa8937727f09d5540f91bf8951f2fb71e897ec0f57f09703",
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
