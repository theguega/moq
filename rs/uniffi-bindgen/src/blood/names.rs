//! What each moq-ffi name is called in Blood.

use std::collections::BTreeMap;

use heck::{ToSnakeCase, ToUpperCamelCase};

/// A type's Blood namespace and its name there.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TypeName {
	pub namespace: &'static str,
	pub name: String,
}

impl TypeName {
	/// The name from any namespace.
	pub fn full(&self) -> String {
		format!("{}.{}", self.namespace, self.name)
	}
}

/// Types media.rs defines for the layers below it, which every binding keeps at the root.
const ROOT: &[&str] = &["MoqTimestamp", "MoqFrame", "MoqFrameHeader", "MoqDatagram"];

/// Place a type the way every other binding does (doc/lib/layers.md): the namespace is its layer,
/// so the layer's name leaves the type's.
pub fn type_name(module_path: &str, name: &str) -> TypeName {
	let (namespace, layer) = match module_path.rsplit("::").next() {
		_ if ROOT.contains(&name) => ("moq", ""),
		Some("media") => ("moq.media", "Media"),
		Some("json") => ("moq.json", "Json"),
		Some("audio") => ("moq.audio", "Audio"),
		Some("video") => ("moq.video", "Video"),
		_ => ("moq", ""),
	};
	let name = name.strip_prefix("Moq").unwrap_or(name);
	let name = name.strip_prefix(layer).unwrap_or(name);
	TypeName {
		namespace,
		name: name.to_string(),
	}
}

/// A free function, which every binding keeps at the root.
pub fn function(name: &str) -> String {
	let name = name.strip_prefix("moq_").unwrap_or(name);
	// `moq_error_is_auth(err)` is a question about an error, so it is one's companion.
	match name.strip_prefix("error_") {
		Some(name) => format!("Error.{}", ident(name)),
		None => ident(name),
	}
}

/// A function, field, or parameter.
pub fn ident(name: &str) -> String {
	let name = name.to_snake_case();
	match name.as_str() {
		// Words Blood reserves, which it spells like Rust's raw identifiers.
		"region" | "recur" | "test" => format!("r#{name}"),
		_ => name,
	}
}

pub fn variant(name: &str) -> String {
	name.to_upper_camel_case()
}

/// A free function's Blood name from any namespace.
pub fn function_full(name: &str) -> String {
	format!("moq.{}", function(name))
}

/// Rewrites doc comments from Rust's names into Blood's.
#[derive(Default)]
pub struct Docs {
	/// Every type and function moq-ffi exports, as Rust and Blood each name it.
	names: BTreeMap<String, String>,
}

impl Docs {
	pub fn new(names: BTreeMap<String, String>) -> Self {
		Self { names }
	}

	pub fn rewrite(&self, text: &str) -> String {
		// An async function here is a blocking call, so there is no future to drop.
		let text = unlink(text).replace(
			"Drop the\nreturned future to cancel",
			"Cancel the\ntask it runs in to stop it",
		);
		let mut out = String::new();
		let mut rest = text.as_str();
		let mut code = false;
		while let Some(next) = rest.chars().next() {
			let end = path_end(rest);
			if end == 0 {
				code ^= next == '`';
				out.push(next);
				rest = &rest[next.len_utf8()..];
				continue;
			}
			let (path, after) = rest.split_at(end);
			let value = match path {
				"null" => Some(".None"),
				"None" if !after.starts_with(" of") => Some(".None"),
				"Some" if after.starts_with('(') => Some(".Some"),
				_ => None,
			};
			match value {
				// `Option.None` is already whole.
				Some(value) if out.ends_with('.') => out.push_str(&value[1..]),
				Some(value) if code => out.push_str(value),
				Some(".Some") => out.push_str(path),
				Some(value) => {
					out.push('`');
					out.push_str(value);
					out.push('`');
				}
				None => out.push_str(&self.path(path)),
			}
			rest = after;
		}
		out
	}

	/// One Rust path. Modules ahead of a name moq-ffi exports are Rust's own, so they go.
	fn path(&self, path: &str) -> String {
		let mut parts: Vec<&str> = path.split("::").collect();
		if let Some(at) = parts.iter().rposition(|part| self.names.contains_key(*part)) {
			parts.drain(..at);
		}
		if parts.len() > 1 && parts[0] == "Self" {
			parts.remove(0);
		}
		let first = self.names.get(parts[0]).map_or(parts[0], String::as_str);
		std::iter::once(first)
			.chain(parts[1..].iter().copied())
			.collect::<Vec<_>>()
			.join(".")
	}
}

/// How much of `text` is one identifier or `::` path, or zero when it starts with neither.
fn path_end(text: &str) -> usize {
	let word = |text: &str| {
		text.find(|c: char| !c.is_alphanumeric() && c != '_')
			.unwrap_or(text.len())
	};
	let mut end = word(text);
	while end > 0 && text[end..].starts_with("::") {
		let next = word(&text[end + 2..]);
		if next == 0 {
			break;
		}
		end += 2 + next;
	}
	end
}

/// Keep the text of Rustdoc's `[text](Self::item)` and `[`Item`]`. A link to a page stays.
fn unlink(text: &str) -> String {
	let mut out = String::new();
	let mut rest = text;
	while let Some(start) = rest.find("](") {
		let target = &rest[start + 2..];
		let end = target.find(')').unwrap_or(target.len());
		out.push_str(&rest[..start]);
		if target[..end].contains("://") {
			out.push_str(&rest[start..start + 2 + end]);
			rest = &target[end..];
			continue;
		}
		if let Some(open) = out.rfind('[') {
			out.remove(open);
		}
		rest = target.get(end + 1..).unwrap_or("");
	}
	out.push_str(rest);
	out.replace("[`", "`").replace("`]", "`")
}

#[cfg(test)]
mod tests {
	use super::*;

	fn docs(text: &str) -> String {
		let names = [
			("MoqMediaTrackProducer", "moq.media.TrackProducer"),
			("MoqTrackInfo", "moq.TrackInfo"),
			("moq_error_retry", "moq.Error.retry"),
		];
		Docs::new(names.map(|(from, to)| (from.to_string(), to.to_string())).into()).rewrite(text)
	}

	#[test]
	fn names_resolve_through_the_same_map_as_the_code() {
		assert_eq!(
			docs("[`crate::media::MoqMediaTrackProducer::audio`]"),
			"`moq.media.TrackProducer.audio`"
		);
		assert_eq!(docs("[it](MoqTrackInfo::scale), `Self::next`"), "it, `next`");
		assert_eq!(docs("Ask `moq_error_retry`."), "Ask `moq.Error.retry`.");
	}

	#[test]
	fn what_is_not_a_path_stays() {
		let text = "Bind `[::]:443`: see [the RFC](https://example.com/rfc).";
		assert_eq!(docs(text), text);
	}

	#[test]
	fn absent_values_are_options() {
		assert_eq!(
			docs("`None`, or null, and `Some(0)`. None of it."),
			"`.None`, or `.None`, and `.Some(0)`. None of it."
		);
	}
}
