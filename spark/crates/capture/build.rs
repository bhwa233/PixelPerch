fn main() {
    println!("cargo:rerun-if-changed=../../assets/pane.ico");
    let mut res = winres::WindowsResource::new();
    res.set_icon("../../assets/pane.ico");
    res.compile().expect("compile Windows icon resource");
}
