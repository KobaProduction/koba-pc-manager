fn main() {
    let resource = "../../packaging/windows/rust-app-icon.rc";
    println!("cargo:rerun-if-changed={resource}");
    println!("cargo:rerun-if-changed=../../assets/app-icon.ico");
    embed_resource::compile(
        resource,
        embed_resource::ParamsIncludeDirs(&["../../assets"]),
    )
    .manifest_required()
    .expect("Windows application icon");
}
