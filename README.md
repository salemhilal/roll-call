# Roll Call

A Mac app that searches your photos by what they show, with [rclip](https://github.com/yurijmikhalevich/rclip). It
searches folders, Lightroom catalogs and Apple Photos libraries, by words or by example, and tells who's in the photos.
Everything runs on the Mac.

[FEATURES.md](FEATURES.md) lists what it does, [PLAN.md](PLAN.md) says why it works the way it does and what's next, and
[BUGLIST.md](BUGLIST.md) has what's known to be wrong.

## Installing

Download the zip from the latest release, open it, and move Roll Call to Applications. It needs macOS 14 or newer and
Apple silicon. When it's first opened, it downloads about 1 GB of models.

For Apple Photos libraries, allow it in System Settings, Privacy & Security, Full Disk Access.

There are no automatic updates: download the new version and replace the old one.

## Building

It needs Xcode, CMake, and Rust through [rustup](https://rustup.rs), which gets the right version by itself.

```bash
cargo run --profile quick             # runs it
cargo test --profile quick -p roll-call
scripts/bundle.sh                     # builds Roll Call.app
```

## Releasing

Go through the lines marked **by hand** in FEATURES.md. Then publish a release on GitHub with a new tag like `v0.2.0`, or
push the tag, which makes the release too:

```bash
git tag v0.2.0 && git push origin v0.2.0
```

[The workflow](.github/workflows/release.yml) runs the tests, builds the app with the version from the tag, has Apple
notarize it, and attaches it to the release. To rehearse that without a release, run it from the Actions tab or with
`gh workflow run release.yml`.

It needs these secrets in the repository's settings:

| Secret | What it is |
| --- | --- |
| `DEVELOPER_ID_CERT_P12` | The Developer ID Application certificate and its key, exported as .p12, in base64 |
| `DEVELOPER_ID_CERT_PASSWORD` | The password of that file |
| `ASC_KEY_P8` | An App Store Connect API key, for notarizing, in base64 |
| `ASC_KEY_ID` | Its ID |
| `ASC_ISSUER_ID` | Its issuer's ID |
