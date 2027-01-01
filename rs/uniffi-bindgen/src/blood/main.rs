//! Render moq-ffi as Blood sources for the `blood/moq` package.
//!
//! `uniffi-bindgen-blood LIBRARY OUT` reads the UniFFI metadata in a built `libmoq_ffi` and writes
//! one file per Blood namespace, plus the foreign calls and the value codecs they share. The
//! hand-written half of the package holds the runtime these files call: `internal.blood` and
//! `shim.c`.

mod names;
mod render;

use anyhow::{Context, bail};
use camino::Utf8PathBuf;
use uniffi_bindgen::BindgenLoader;

fn main() -> anyhow::Result<()> {
	let args: Vec<String> = std::env::args().skip(1).collect();
	let [library, out] = args.as_slice() else {
		bail!("usage: uniffi-bindgen-blood LIBRARY OUT");
	};
	let (library, out) = (Utf8PathBuf::from(library), Utf8PathBuf::from(out));

	let loader = BindgenLoader::new(Default::default(), Default::default());
	let metadata = loader
		.load_metadata(&library)
		.with_context(|| format!("reading the UniFFI metadata of {library}"))?;
	let mut components = loader.load_cis(metadata)?;
	let Some(mut ci) = components.pop() else {
		bail!("{library} has no UniFFI metadata");
	};
	if !components.is_empty() {
		bail!("{library} has several UniFFI components, and the Blood backend renders one");
	}
	ci.derive_ffi_funcs()?;

	let files = render::render(&ci)?;
	// A name the library dropped would otherwise survive in a file nothing renders any more.
	if out.exists() {
		std::fs::remove_dir_all(&out)?;
	}
	std::fs::create_dir_all(&out)?;
	for (name, source) in files {
		std::fs::write(out.join(&name), source).with_context(|| format!("writing {name}"))?;
	}
	Ok(())
}
