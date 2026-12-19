//! Icon and version metadata of the Windows `.exe`. No effect outside Windows.

fn main() {
  println!("cargo:rerun-if-changed=build.rs");
  println!("cargo:rerun-if-changed=packaging/icons/icon.ico");
  #[cfg(windows)]
  if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows") {
    let mut resource = winresource::WindowsResource::new();
    resource
      .set_icon("packaging/icons/icon.ico")
      .set("ProductName", "Corrode music")
      .set("FileDescription", "Corrode music")
      .set("OriginalFilename", "corrode-music.exe")
      .set("CompanyName", "Pouskit")
      .set("LegalCopyright", "Copyright (c) 2026 rootscripts, Pouskit");
    if let Err(error) = resource.compile() {
      panic!("failed to embed Windows resources: {error}");
    }
  }
}
