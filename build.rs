fn main() {
    embed_resource::compile("assets/ilha.rc", embed_resource::NONE).manifest_optional().unwrap();
}
