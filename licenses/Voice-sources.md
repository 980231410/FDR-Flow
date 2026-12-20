# FDR Flow microphone processing components

- Xiph RNNoise, https://github.com/xiph/rnnoise/tree/70f1d256acd4b34a572f999a05c87bf00b67730d (see RNNoise.txt). The 48 kHz x64 DLL embeds Xiph's sparse little weights. Model archive https://media.xiph.org/rnnoise/models/rnnoise_data-0a8755f8e2d834eff6a54714ecc7d75f9932e845df35f8b59bc52a7cfe6e8b37.tar.gz has the SHA-256 in its filename. Source rnnoise_data_little.c SHA-256 EEA1AA6FD8726D161876508A6F7D79022BF6EC82508660B4C1AC27C4F9B76C04. MSVC 14.52.37025, SDK 10.0.26100.0, SSE2. DLL SHA-256 A5A3A1F2A37BA4AE7D0527EB01B91F6887AFB46A2CED277DB3A1E51E5AF2FA39.

The quality model comes from the [DeepFilterNet repository](https://github.com/Rikorose/DeepFilterNet/tree/7b14b895fe7fc42cab72b4a4c1e49c982bd6404b/models). See [DeepFilterNet.txt](DeepFilterNet.txt) and [DeepFilter-NOTICE.txt](DeepFilter-NOTICE.txt). The conversion tool exposes streaming state and validates the results against all three original ONNX graphs. No retraining or quantization.

## Native dependencies on Windows x64

The Rust packager extracts only the native files listed below. It checks both the source archive and the individual binary hashes. The NuGet archives are a distribution format. No .NET host or managed audio wrapper is loaded.

| Package | SHA-256 of the archive |
| --- | --- |
| [Microsoft.ML.OnnxRuntime 1.24.4](https://www.nuget.org/packages/Microsoft.ML.OnnxRuntime/1.24.4) | `4B978D5065B85E7004B6C6F60CA494BD978FBE6836CBF0A0B52D82B61AB99638` |
| [SoundFlow.Extensions.WebRtc.Apm 1.4.2](https://www.nuget.org/packages/SoundFlow.Extensions.WebRtc.Apm/1.4.2) | `05BD1FADE1FB810947FF8EEEC97AB1514E8011EAAEEFC64321C4050DFA6DD836` |

| File | SHA-256 |
| --- | --- |
| `Runtime/onnxruntime.dll` | `B95EFB2113B603BBBF3F191061C5516A871ED546893C820E4F3B7B6C358DBF2A` |
| `Runtime/onnxruntime_providers_shared.dll` | `F2540B89707B47895C2A732BFD04E34A695C580D22301EF44C0F01F09B001673` |
| `Effects/webrtc-apm.dll` | `30C90398DCB482280C3852111485567864D20C3D3FEB1D26F8B37A244271C297` |
| `Effects/rnnoise.dll` | `A5A3A1F2A37BA4AE7D0527EB01B91F6887AFB46A2CED277DB3A1E51E5AF2FA39` |
| `Models/DeepFilterNet3.onnx` | `54C77469ED3EB76010CA21F560ED4EC9B790F2F996354CD225550077FF62F9FB` |

The ONNX Runtime CPU library is accessed via C API v24. See [OnnxRuntime.txt](OnnxRuntime.txt), [OnnxRuntime-ThirdParty.txt](OnnxRuntime-ThirdParty.txt) and [SOUNDFLOW-THIRD-PARTY-NOTICES.txt](SOUNDFLOW-THIRD-PARTY-NOTICES.txt).
