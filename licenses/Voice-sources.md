# FDR Flow microphone processing components

- Xiph RNNoise, https://github.com/xiph/rnnoise/tree/70f1d256acd4b34a572f999a05c87bf00b67730d (see RNNoise.txt). The 48 kHz x64 DLL embeds Xiph's sparse little weights. Model archive https://media.xiph.org/rnnoise/models/rnnoise_data-0a8755f8e2d834eff6a54714ecc7d75f9932e845df35f8b59bc52a7cfe6e8b37.tar.gz has the SHA-256 in its filename. Source rnnoise_data_little.c SHA-256 EEA1AA6FD8726D161876508A6F7D79022BF6EC82508660B4C1AC27C4F9B76C04. MSVC 14.52.37025, SDK 10.0.26100.0, SSE2. DLL SHA-256 A5A3A1F2A37BA4AE7D0527EB01B91F6887AFB46A2CED277DB3A1E51E5AF2FA39.
- DeepFilterNet3 retains the existing distribution, model metadata and notices.
