# Verify the ArkaWM USB download

Extract the artifact into an empty directory. Get `cosign.pub` from your independently trusted ArkaOS checkout or release-key distribution. Set `key` to its absolute path. Run these commands in the extracted directory before writing the image to a USB stick.

```sh
key=/path/to/trusted/arkaos/cosign.pub
base64 -d arka-stick.raw.zst.sha256.sig > checksum.sig &&
  openssl dgst -sha256 -verify "$key" -signature checksum.sig arka-stick.raw.zst.sha256 &&
  sha256sum --check --strict arka-stick.raw.zst.sha256
```

Continue only when OpenSSL prints `Verified OK` and the checksum check prints `arka-stick.raw.zst: OK`. The signature authenticates the checksum manifest. The checksum verifies the downloaded compressed image.
