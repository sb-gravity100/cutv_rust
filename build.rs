fn main() {
    #[cfg(windows)]
    {
        let mut res = winres::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        // File properties shown by Explorer and Task Manager (19g); the
        // version fields come from CARGO_PKG_VERSION automatically.
        res.set("ProductName", "CutV");
        res.set("FileDescription", "CutV - a video cutting tool tailored for every user");
        res.set("LegalCopyright", "Copyright (C) CutV contributors. Licensed under AGPL-3.0-or-later.");
        res.set("OriginalFilename", "cutv_rust.exe");
        res.set("InternalName", "cutv");
        res.compile().expect("failed to embed Windows icon/version resource");
    }
}
