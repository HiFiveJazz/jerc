fn main() {
    #[cfg(feature = "patch-syntax")]
    {
        use std::path::PathBuf;
        use syntect::parsing::SyntaxSetBuilder;

        println!("cargo:rerun-if-changed=assets/patch-syntax");
        let mut builder = SyntaxSetBuilder::new();
        builder.add_plain_text_syntax();
        builder
            .add_from_folder("assets/patch-syntax", true)
            .expect("valid bundled patch syntax definitions");
        let destination = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"))
            .join("patch-syntax.packdump");
        syntect::dumps::dump_to_uncompressed_file(&builder.build(), destination)
            .expect("write patch syntax definitions");
    }
}
