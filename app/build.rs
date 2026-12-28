//! Puts the app's name into the program itself, for when it runs without a bundle: macOS would call it by its file's
//! name in the menu bar.

const PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key>
  <string>Roll Call</string>
  <key>CFBundleDisplayName</key>
  <string>Roll Call</string>
</dict>
</plist>
"#;

fn main() {
  println!("cargo:rerun-if-changed=build.rs");
  let file = std::path::Path::new(&std::env::var("OUT_DIR").expect("Cargo sets it")).join("Info.plist");
  std::fs::write(&file, PLIST).expect("the build folder can be written to");
  println!(
    "cargo:rustc-link-arg-bins=-Wl,-sectcreate,__TEXT,__info_plist,{}",
    file.display()
  );
}
