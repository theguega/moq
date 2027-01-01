//! Turn a `ComponentInterface` into Blood sources.
//!
//! - An object is a struct over a `Shared` reference to its `Arc`. `Shared` must be consumed, so
//!   the compiler refuses a program that leaks a handle, and it crosses tasks, which a
//!   `linear struct` of our own could not. A call borrows its receiver and any object argument.
//! - An object whose only constructors are named constants (`MoqAudioCodec::opus`) is a plain
//!   `Copy` value here: it holds which constant it is, and no Rust memory.
//! - A record or enum is a plain value with public fields. One that holds an object must be
//!   consumed like the object, and moves into the call that takes it.
//! - An async function waits for its future, and ends early when the task around it is cancelled.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use anyhow::{Context, bail, ensure};
use heck::ToSnakeCase;
use uniffi_bindgen::ComponentInterface;
use uniffi_bindgen::interface::{
	AsType, Callable, DefaultValue, Enum, FfiFunction, FfiType, Field, Literal, Method, Object, Record, Type,
};

use crate::names::{self, TypeName};

const HEADER: &str = "// Rendered from moq-ffi by rs/uniffi-bindgen. Do not edit.\n";

/// Every namespace the package has, in the order `render` writes them.
const NAMESPACES: &[&str] = &["moq", "moq.media", "moq.json", "moq.audio", "moq.video"];

/// The most bytes `blood lint` lets a type copy implicitly.
const COPY_LIMIT: usize = 64;

/// Render every file, as its name and contents.
pub fn render(ci: &ComponentInterface) -> anyhow::Result<Vec<(String, String)>> {
	ensure!(
		ci.callback_interface_definitions().is_empty(),
		"the Blood backend renders no callback interfaces"
	);
	Renderer::new(ci)?.render()
}

struct Renderer<'a> {
	ci: &'a ComponentInterface,
	docs: names::Docs,
	/// Objects that render as plain constants.
	constants: BTreeSet<String>,
	/// Records and enums that hold an object, so must be consumed.
	linear: BTreeSet<String>,
	/// The types that cross in each direction, by their codec's name.
	codecs: [BTreeMap<String, Type>; 2],
	/// The types that cross as a whole argument or result, rather than inside one.
	whole: [BTreeMap<String, Type>; 2],
}

/// Which way a value crosses.
#[derive(Clone, Copy, PartialEq)]
enum Way {
	ToRust,
	FromRust,
}

/// How a parameter reaches the function.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
	Borrow,
	Move,
}

impl<'a> Renderer<'a> {
	fn new(ci: &'a ComponentInterface) -> anyhow::Result<Self> {
		let mut this = Self {
			ci,
			docs: names::Docs::default(),
			constants: ci
				.object_definitions()
				.iter()
				.filter(|object| is_constant(object))
				.map(|object| object.name().to_string())
				.collect(),
			linear: BTreeSet::new(),
			codecs: Default::default(),
			whole: Default::default(),
		};
		// Holding an object is contagious, so repeat until no record or enum joins.
		loop {
			let before = this.linear.len();
			for record in ci.record_definitions() {
				if record.fields().iter().any(|field| this.is_linear(&field.as_type())) {
					this.linear.insert(record.name().to_string());
				}
			}
			for item in ci.enum_definitions() {
				let mut fields = item.variants().iter().flat_map(|variant| variant.fields());
				if fields.any(|field| this.is_linear(&field.as_type())) {
					this.linear.insert(item.name().to_string());
				}
			}
			if this.linear.len() == before {
				break;
			}
		}
		let types = (ci.object_definitions().iter().map(AsType::as_type))
			.chain(ci.record_definitions().iter().map(AsType::as_type))
			.chain(ci.enum_definitions().iter().map(AsType::as_type))
			.map(|ty| (ty.name().unwrap_or_default().to_string(), this.named(&ty).full()));
		let functions = (ci.function_definitions().iter())
			.map(|function| (function.name().to_string(), names::function_full(function.name())));
		this.docs = names::Docs::new(types.chain(functions).collect());
		Ok(this)
	}

	fn render(mut self) -> anyhow::Result<Vec<(String, String)>> {
		self.check_names()?;
		let mut sources: BTreeMap<&str, String> = NAMESPACES.iter().map(|ns| (*ns, String::new())).collect();

		let (constants, objects): (Vec<_>, Vec<_>) =
			(self.ci.object_definitions().iter()).partition(|object| self.constants.contains(object.name()));
		for object in objects {
			let name = self.named(&object.as_type());
			let source = self.object(object, &name)?;
			sources.get_mut(name.namespace).unwrap().push_str(&source);
		}
		for record in self.ci.record_definitions() {
			let name = self.named(&record.as_type());
			let source = self.record(record, &name)?;
			sources.get_mut(name.namespace).unwrap().push_str(&source);
		}
		for item in self.ci.enum_definitions() {
			let name = self.named(&item.as_type());
			let source = self.enumeration(item, &name)?;
			sources.get_mut(name.namespace).unwrap().push_str(&source);
		}
		for function in self.ci.function_definitions() {
			let name = names::function(function.name());
			let source = self.call(&name, None, function, function.ffi_func(), function.docstring())?;
			sources.get_mut("moq").unwrap().push_str(&source);
		}
		// After every call, which is what says whether Rust returns one.
		for object in constants {
			let name = self.named(&object.as_type());
			let source = self.constant(object, &name)?;
			sources.get_mut(name.namespace).unwrap().push_str(&source);
		}

		let mut files: Vec<(String, String)> = sources
			.into_iter()
			.map(|(ns, body)| {
				let file = ns.rsplit('.').next().unwrap();
				(format!("{file}.blood"), format!("{HEADER}namespace {ns}\n{body}"))
			})
			.collect();
		files.push(("native.blood".to_string(), self.native()?));
		// Last: rendering the rest is what collects the codecs.
		files.push(("codec.blood".to_string(), self.codec()?));
		files.push(("checksum_tests.blood".to_string(), self.checksums()));
		Ok(files)
	}

	/// Refuse names that would collide once the prefixes are gone.
	fn check_names(&self) -> anyhow::Result<()> {
		let mut seen = BTreeSet::new();
		for object in self.ci.object_definitions() {
			let name = self.named(&object.as_type());
			let mut members: Vec<_> = object
				.methods()
				.iter()
				.map(|method| names::ident(method.name()))
				.collect();
			members.extend(object.constructors().iter().map(|ctor| names::ident(ctor.name())));
			// What this backend adds beside the object's own methods.
			members.extend(["release", "share", "from_raw", "to_raw"].map(str::to_string));
			for member in members {
				let full = format!("{}.{member}", name.full());
				if !seen.insert(full.clone()) {
					bail!("two functions are named {full}");
				}
			}
		}
		let types = (self.ci.object_definitions().iter().map(AsType::as_type))
			.chain(self.ci.record_definitions().iter().map(AsType::as_type))
			.chain(self.ci.enum_definitions().iter().map(AsType::as_type));
		for ty in types {
			let name = self.named(&ty).full();
			if !seen.insert(name.clone()) {
				bail!("two types are named {name}");
			}
		}
		Ok(())
	}

	fn write_docs(&self, out: &mut String, docs: Option<&str>, depth: usize) {
		let Some(docs) = docs else { return };
		let indent = "    ".repeat(depth);
		for line in self.docs.rewrite(docs.trim()).lines() {
			let line = format!("{indent}/// {}", line.trim_end());
			out.push_str(line.trim_end());
			out.push('\n');
		}
	}

	fn named(&self, ty: &Type) -> TypeName {
		match ty {
			Type::Object { module_path, name, .. }
			| Type::Record { module_path, name }
			| Type::Enum { module_path, name } => names::type_name(module_path, name),
			_ => unreachable!("{ty:?} has no name of its own"),
		}
	}

	/// Whether a value of `ty` must be consumed.
	fn is_linear(&self, ty: &Type) -> bool {
		match ty {
			Type::Object { name, .. } => !self.constants.contains(name),
			Type::Record { name, .. } | Type::Enum { name, .. } => self.linear.contains(name),
			Type::Optional { inner_type } | Type::Sequence { inner_type } => self.is_linear(inner_type),
			Type::Map { value_type, .. } => self.is_linear(value_type),
			_ => false,
		}
	}

	/// The size and alignment of a `ty` that owns nothing, or `None` for one that does. Blood
	/// orders a struct's fields to leave no gap between them.
	fn layout(&self, ty: &Type) -> Option<(usize, usize)> {
		let fields = |fields: &[Field]| {
			fields.iter().try_fold((0usize, 1), |(size, most), field| {
				let (next, align) = self.layout(&field.as_type())?;
				Some((size + next, most.max(align)))
			})
		};
		let tagged = |(size, align): (usize, usize)| (align + size, align);
		let (size, align) = match ty {
			Type::String | Type::Bytes | Type::Sequence { .. } | Type::Map { .. } => return None,
			Type::Object { name, .. } => self.constants.contains(name).then_some((1, 1))?,
			Type::Record { name, .. } => fields(self.ci.get_record_definition(name).unwrap().fields())?,
			Type::Enum { name, .. } => {
				let item = self.ci.get_enum_definition(name).unwrap();
				let widest = item.variants().iter().try_fold((0, 1), |(size, most), variant| {
					let (next, align) = fields(variant.fields())?;
					Some((next.max(size), most.max(align)))
				});
				tagged(widest?)
			}
			Type::Optional { inner_type } => tagged(self.layout(inner_type)?),
			Type::UInt8 | Type::Int8 | Type::Boolean => (1, 1),
			Type::UInt16 => (2, 2),
			Type::UInt32 | Type::Int32 | Type::Float32 => (4, 4),
			_ => (8, 8),
		};
		Some((size.next_multiple_of(align), align))
	}

	fn derives(&self, ty: &Type) -> &'static str {
		if self.is_linear(ty) {
			// Only a handle's own functions can copy or compare it.
			""
		} else if self.layout(ty).is_some_and(|(size, _)| size <= COPY_LIMIT) {
			"@derive(Copy, Eq, Show)\n"
		} else {
			"@derive(Eq, Show)\n"
		}
	}

	/// The type a field or a result has.
	fn owned(&self, ty: &Type) -> anyhow::Result<String> {
		Ok(match ty {
			Type::UInt8 => "u8".into(),
			Type::Int8 => "i8".into(),
			Type::UInt16 => "u16".into(),
			Type::UInt32 => "u32".into(),
			Type::Int32 => "i32".into(),
			Type::UInt64 => "u64".into(),
			Type::Float32 => "f32".into(),
			Type::Float64 => "f64".into(),
			Type::Boolean => "bool".into(),
			Type::String => "str".into(),
			Type::Bytes => "Vec<u8>".into(),
			Type::Duration => "std.time.Duration".into(),
			Type::Object { .. } | Type::Record { .. } | Type::Enum { .. } => self.named(ty).full(),
			Type::Optional { inner_type } => format!("Option<{}>", self.owned(inner_type)?),
			Type::Sequence { inner_type } => {
				ensure!(!self.is_linear(inner_type), "no list of objects has a Blood shape yet");
				format!("Vec<{}>", self.owned(inner_type)?)
			}
			Type::Map { key_type, value_type } => {
				ensure!(!self.is_linear(value_type), "no map of objects has a Blood shape yet");
				format!("Map<{}, {}>", self.owned(key_type)?, self.owned(value_type)?)
			}
			_ => bail!("{ty:?} has no Blood type yet"),
		})
	}

	/// A parameter's type and mode: borrowed, unless the call has to consume it.
	fn param(&self, ty: &Type) -> anyhow::Result<(Mode, String)> {
		Ok(match ty {
			Type::Object { .. } => (Mode::Borrow, self.owned(ty)?),
			_ if self.is_linear(ty) => (Mode::Move, self.owned(ty)?),
			Type::Bytes => (Mode::Borrow, "[u8]".into()),
			Type::Sequence { inner_type } => (Mode::Borrow, format!("[{}]", self.owned(inner_type)?)),
			_ => (Mode::Borrow, self.owned(ty)?),
		})
	}

	fn object(&mut self, object: &Object, name: &TypeName) -> anyhow::Result<String> {
		let mut out = String::from("\n");
		let short = &name.name;
		self.write_docs(&mut out, object.docstring(), 0);
		let clone = op_name(object.ffi_object_clone());
		let free = op_name(object.ffi_object_free());
		write!(
			out,
			"pub struct {short} {{ priv raw: Shared<u64> }}\n\n\
			 /// Another handle to the same object, to keep or to hand to another task. Release both.\n\
			 pub fn {short}.share(this: {short}) -> {short} {{ {short} {{ raw: this.raw.share() }} }}\n\n\
			 /// Let go of this handle. Letting go of the last one drops the object.\n\
			 pub fn {short}.release(move this: {short}) needs {{ moq.Native }} {{\n\
			 \x20   let {short} {{ raw }} = this\n\
			 \x20   Shared.release_with(move raw) {{ move raw =>\n\
			 \x20       let status = moq.internal.Status {{}}\n\
			 \x20       moq.Native.{free}(raw, mut status)\n\
			 \x20       moq.internal.check_infallible(status)\n\
			 \x20   }}\n}}\n\n\
			 /// For the rendered bindings: take over a reference Rust returned.\n\
			 pub fn {short}.from_raw(raw: u64) -> {short} {{ {short} {{ raw: Shared.new(raw) }} }}\n\n\
			 /// For the rendered bindings: a reference for Rust to keep.\n\
			 pub fn {short}.to_raw(this: {short}) -> u64 needs {{ moq.Native }} {{\n\
			 \x20   let status = moq.internal.Status {{}}\n\
			 \x20   let raw = this.raw.with {{ raw => moq.Native.{clone}(raw, mut status) }}\n\
			 \x20   moq.internal.check_infallible(status)\n\
			 \x20   raw\n}}\n"
		)?;

		for ctor in object.constructors() {
			let function = format!("{short}.{}", names::ident(ctor.name()));
			out.push_str(&self.call(&function, None, ctor, ctor.ffi_func(), ctor.docstring())?);
		}
		for method in object.methods() {
			let function = format!("{short}.{}", names::ident(method.name()));
			let receiver = Some(object.as_type());
			out.push_str(&self.call(&function, receiver, method, method.ffi_func(), method.docstring())?);
		}
		out.push_str(&self.traits(object, short)?);
		Ok(out)
	}

	/// `Debug`, `Display`, `Eq`, and `Hash`, which Blood's own traits cannot reach Rust for.
	fn traits(&mut self, object: &Object, short: &str) -> anyhow::Result<String> {
		let traits = object.uniffi_trait_methods();
		let mut out = String::new();
		let mut method = |function: &str, docs: &str, method: Option<Method>| -> anyhow::Result<()> {
			if let Some(method) = method {
				let function = format!("{short}.{function}");
				let receiver = Some(object.as_type());
				out.push_str(&self.call(&function, receiver, &method, method.ffi_func(), Some(docs))?);
			}
			Ok(())
		};
		method("debug", "What it holds, for a log.", traits.debug_fmt)?;
		method("display", "The text that names it.", traits.display_fmt)?;
		method("equals", "Whether both are the same value.", traits.eq_eq)?;
		method("hash", "A hash that equal values share.", traits.hash_hash)?;
		Ok(out)
	}

	/// An object that only ever names one of Rust's constants.
	fn constant(&mut self, object: &Object, name: &TypeName) -> anyhow::Result<String> {
		let mut out = String::from("\n");
		let short = &name.name;
		self.write_docs(&mut out, object.docstring(), 0);
		writeln!(out, "@derive(Copy, Eq, Hash)\npub struct {short} {{ priv tag: u8 }}\n")?;
		let ctors = object.constructors();
		for (tag, ctor) in ctors.iter().enumerate() {
			self.write_docs(&mut out, ctor.docstring(), 0);
			let ctor = names::ident(ctor.name());
			writeln!(
				out,
				"pub fn {short}.{ctor}() -> {short} {{ {short} {{ tag: {tag} }} }}\n"
			)?;
		}
		writeln!(out, "impl std.Show for {short} {{")?;
		writeln!(out, "    fn show(this: {short}, mut out: str) {{")?;
		writeln!(out, "        out.push(match this.tag {{")?;
		for (tag, ctor) in ctors.iter().enumerate().take(ctors.len() - 1) {
			writeln!(out, "            {tag} => \"{short}.{}\",", names::ident(ctor.name()))?;
		}
		let last = ctors.last().unwrap();
		writeln!(out, "            _ => \"{short}.{}\"", names::ident(last.name()))?;
		writeln!(out, "        }})\n    }}\n}}\n")?;

		writeln!(out, "/// For the rendered bindings: Rust's own value for this.")?;
		writeln!(
			out,
			"pub fn {short}.to_raw(this: {short}) -> u64 needs {{ moq.Native }} {{"
		)?;
		writeln!(out, "    let status = moq.internal.Status {{}}")?;
		writeln!(out, "    let raw = match this.tag {{")?;
		for (tag, ctor) in ctors.iter().enumerate() {
			let tag = if tag + 1 == ctors.len() {
				"_".to_string()
			} else {
				tag.to_string()
			};
			let comma = if tag == "_" { "" } else { "," };
			writeln!(
				out,
				"        {tag} => moq.Native.{}(mut status){comma}",
				op_name(ctor.ffi_func())
			)?;
		}
		writeln!(out, "    }}\n    moq.internal.check_infallible(status)\n    raw\n}}")?;

		for method in object.methods() {
			let function = format!("{short}.{}", names::ident(method.name()));
			let receiver = Some(object.as_type());
			out.push_str(&self.call(&function, receiver, method, method.ffi_func(), method.docstring())?);
		}
		// Rust returns a few of these, and only its own equality says which one it is.
		if self.returns(object) {
			let traits = object.uniffi_trait_methods();
			let eq = traits
				.eq_eq
				.with_context(|| format!("{} has no equality", object.name()))?;
			let eq = op_name(eq.ffi_func());
			let free = op_name(object.ffi_object_free());
			let clone = op_name(object.ffi_object_clone());
			writeln!(out, "\n/// For the rendered bindings: which constant Rust returned.")?;
			writeln!(
				out,
				"pub fn {short}.from_raw(raw: u64) -> {short} needs {{ moq.Native }} {{"
			)?;
			writeln!(out, "    let status = moq.internal.Status {{}}")?;
			writeln!(out, "    let found: Option<{short}> = .None")?;
			writeln!(out, "    for tag in 0..{} {{", ctors.len())?;
			writeln!(out, "        let value = {short} {{ tag: tag.to_u8() }}")?;
			writeln!(out, "        let held = moq.Native.{clone}(raw, mut status)")?;
			writeln!(
				out,
				"        if moq.Native.{eq}(held, value.to_raw(), mut status) != 0 {{"
			)?;
			writeln!(
				out,
				"            found = .Some(value)\n            break\n        }}\n    }}"
			)?;
			writeln!(out, "    moq.Native.{free}(raw, mut status)")?;
			writeln!(out, "    moq.internal.check_infallible(status)")?;
			writeln!(out, "    let .Some(value) = found else {{")?;
			writeln!(
				out,
				"        moq.Native.panicked(\"{} has an unknown value\")",
				name.full()
			)?;
			writeln!(out, "        return {short} {{ tag: 0 }}\n    }}\n    value\n}}")?;
		}
		Ok(out)
	}

	/// Whether any call returns `object`, on its own or inside another value.
	fn returns(&self, object: &Object) -> bool {
		let ty = object.as_type();
		self.codecs[Way::FromRust as usize].values().any(|other| *other == ty)
	}

	fn record(&mut self, record: &Record, name: &TypeName) -> anyhow::Result<String> {
		let mut out = String::from("\n");
		let short = &name.name;
		self.write_docs(&mut out, record.docstring(), 0);
		out.push_str(self.derives(&record.as_type()));
		writeln!(out, "pub struct {short} {{")?;
		for field in record.fields() {
			self.write_docs(&mut out, field.docstring(), 1);
			writeln!(out, "    {}", self.field(field)?)?;
		}
		writeln!(out, "}}")?;
		if self.linear.contains(record.name()) {
			self.release_record(&mut out, record, short)?;
		}
		Ok(out)
	}

	fn field(&self, field: &Field) -> anyhow::Result<String> {
		let ty = field.as_type();
		let mut out = format!("{}: {}", names::ident(field.name()), self.owned(&ty)?);
		if let Some(default) = field.default_value() {
			write!(out, " = {}", self.default(default, &ty)?)?;
		}
		Ok(out)
	}

	fn default(&self, default: &DefaultValue, ty: &Type) -> anyhow::Result<String> {
		let literal = match default {
			DefaultValue::Literal(literal) => literal,
			DefaultValue::Default => {
				ensure!(matches!(ty, Type::Record { .. }), "{ty:?} has no default of its own");
				return Ok(format!("{} {{}}", self.named(ty).full()));
			}
		};
		Ok(match literal {
			Literal::Boolean(value) => value.to_string(),
			Literal::String(value) => format!("{value:?}"),
			Literal::UInt(value, ..) => value.to_string(),
			Literal::Int(value, ..) => value.to_string(),
			Literal::EmptySequence => "[]".into(),
			Literal::None => ".None".into(),
			_ => bail!("the default {literal:?} has no Blood form yet"),
		})
	}

	fn enumeration(&mut self, item: &Enum, name: &TypeName) -> anyhow::Result<String> {
		let mut out = String::from("\n");
		let short = &name.name;
		self.write_docs(&mut out, item.docstring(), 0);
		out.push_str(self.derives(&item.as_type()));
		writeln!(out, "pub enum {short} {{")?;
		for variant in item.variants() {
			self.write_docs(&mut out, variant.docstring(), 1);
			let name = names::variant(variant.name());
			if variant.fields().is_empty() {
				writeln!(out, "    {name}")?;
				continue;
			}
			let fields: Vec<_> = variant
				.fields()
				.iter()
				.map(|field| self.field(field))
				.collect::<Result<_, _>>()?;
			writeln!(out, "    {name} {{ {} }}", fields.join(", "))?;
		}
		writeln!(out, "}}")?;
		if self.linear.contains(item.name()) {
			self.release_enum(&mut out, item, short)?;
		}
		if item.name() == "MoqError" {
			let display = item
				.uniffi_trait_methods()
				.display_fmt
				.context("MoqError has no Display")?;
			let receiver = Some(item.as_type());
			let docs = Some("What went wrong, for a person to read.");
			out.push_str(&self.call("Error.message", receiver, &display, display.ffi_func(), docs)?);
		}
		Ok(out)
	}

	/// The statement that lets go of every object in `value`.
	fn release(&self, value: &str, ty: &Type) -> String {
		match ty {
			Type::Optional { inner_type } => {
				let inner = self.release("value", inner_type);
				format!("if move {value} is .Some(value) {{ {inner} }}")
			}
			_ => format!("{}.release(move {value})", self.named(ty).full()),
		}
	}

	fn release_record(&self, out: &mut String, record: &Record, short: &str) -> anyhow::Result<()> {
		writeln!(out, "\n/// Let go of every handle in it.")?;
		writeln!(
			out,
			"pub fn {short}.release(move this: {short}) needs {{ moq.Native }} {{"
		)?;
		let fields: Vec<_> = (record.fields().iter())
			.filter(|field| self.is_linear(&field.as_type()))
			.collect();
		let names: Vec<_> = fields.iter().map(|field| names::ident(field.name())).collect();
		let rest = if fields.len() == record.fields().len() {
			""
		} else {
			", .."
		};
		writeln!(out, "    let {short} {{ {}{rest} }} = this", names.join(", "))?;
		for (field, name) in fields.iter().zip(names) {
			writeln!(out, "    {}", self.release(&name, &field.as_type()))?;
		}
		writeln!(out, "}}")?;
		Ok(())
	}

	fn release_enum(&self, out: &mut String, item: &Enum, short: &str) -> anyhow::Result<()> {
		writeln!(out, "\n/// Let go of every handle in it.")?;
		writeln!(
			out,
			"pub fn {short}.release(move this: {short}) needs {{ moq.Native }} {{"
		)?;
		writeln!(out, "    match move this {{")?;
		for variant in item.variants() {
			let fields: Vec<_> = (variant.fields().iter())
				.filter(|field| self.is_linear(&field.as_type()))
				.collect();
			let name = names::variant(variant.name());
			let pattern = match (fields.is_empty(), variant.fields().is_empty()) {
				(_, true) => format!(".{name}"),
				(true, false) => format!(".{name} {{ .. }}"),
				(false, false) => {
					let names: Vec<_> = fields.iter().map(|field| names::ident(field.name())).collect();
					let rest = if fields.len() == variant.fields().len() {
						""
					} else {
						", .."
					};
					format!(".{name} {{ {}{rest} }}", names.join(", "))
				}
			};
			writeln!(out, "        {pattern} => {{")?;
			for field in fields {
				writeln!(
					out,
					"            {}",
					self.release(&names::ident(field.name()), &field.as_type())
				)?;
			}
			writeln!(out, "        }}")?;
		}
		writeln!(out, "    }}\n}}")?;
		Ok(())
	}

	/// One function: lower the arguments, call, check, and lift the result.
	fn call(
		&mut self,
		name: &str,
		receiver: Option<Type>,
		callable: &dyn Callable,
		ffi: &FfiFunction,
		docs: Option<&str>,
	) -> anyhow::Result<String> {
		let mut params = Vec::new();
		let mut args = Vec::new();
		if let Some(receiver) = receiver {
			params.push(format!("this: {}", self.owned(&receiver)?));
			args.push(self.lower("this", &receiver, Mode::Borrow)?);
		}
		for argument in callable.arguments() {
			ensure!(
				!argument.is_borrowed_bytes(),
				"{name} borrows bytes, which Blood does not lower yet"
			);
			let ty = argument.as_type();
			let ident = names::ident(argument.name());
			let (mode, shape) = self.param(&ty)?;
			let mut param = format!("{}{ident}: {shape}", if mode == Mode::Move { "move " } else { "" });
			if let Some(default) = argument.default_value() {
				write!(param, " = {}", self.default(default, &ty)?)?;
			}
			params.push(param);
			args.push(self.lower(&ident, &ty, mode)?);
		}

		let result = callable.return_type().cloned();
		let mut out = String::from("\n");
		self.write_docs(&mut out, docs, 0);
		let throws = callable.throws_type().is_some();
		ensure!(
			throws || !callable.is_async(),
			"{name} is async and cannot fail, so it has no way to report that its task was cancelled"
		);
		let returns = match &result {
			Some(ty) => format!(" -> {}", self.owned(ty)?),
			None => String::new(),
		};
		let fails = if throws { " fails { moq.Error }" } else { "" };
		writeln!(
			out,
			"pub fn {name}({}){returns} needs {{ moq.Native }}{fails} {{",
			params.join(", ")
		)?;

		let op = op_name(ffi);
		let bind = if result.is_some() { "let out = " } else { "" };
		if callable.is_async() {
			let kind = future_kind(self.ci, callable)?;
			writeln!(out, "    let future = moq.Native.{op}({})", args.join(", "))?;
			writeln!(out, "    defer moq.Native.rust_future_free_{kind}(future)")?;
			writeln!(
				out,
				"    moq.internal.wait {{ token => moq.Native.future_poll_{kind}(future, token) }}?"
			)?;
			writeln!(out, "    let status = moq.internal.Status {{}}")?;
			writeln!(
				out,
				"    {bind}moq.Native.rust_future_complete_{kind}(future, mut status)"
			)?;
		} else {
			args.push("mut status".to_string());
			writeln!(out, "    let status = moq.internal.Status {{}}")?;
			writeln!(out, "    {bind}moq.Native.{op}({})", args.join(", "))?;
		}
		if throws {
			writeln!(out, "    moq.internal.check(status)?")?;
		} else {
			writeln!(out, "    moq.internal.check_infallible(status)")?;
		}
		if let Some(ty) = &result {
			writeln!(out, "    {}", self.lift(ty)?)?;
		}
		writeln!(out, "}}")?;
		Ok(out)
	}

	/// The expression that turns `value` into what Rust's function takes.
	fn lower(&mut self, value: &str, ty: &Type, mode: Mode) -> anyhow::Result<String> {
		Ok(match ty {
			Type::UInt8 | Type::Int8 | Type::UInt16 | Type::UInt32 | Type::Int32 | Type::UInt64 => value.into(),
			Type::Float32 | Type::Float64 => value.into(),
			Type::Boolean => format!("if {value} {{ 1 }} else {{ 0 }}"),
			Type::String => format!("moq.internal.lower_str({value})"),
			Type::Object { .. } => format!("{value}.to_raw()"),
			_ => {
				let codec = self.whole(ty, Way::ToRust)?;
				let mode = if mode == Mode::Move { "move " } else { "" };
				format!("moq.internal.lower_{codec}({mode}{value})")
			}
		})
	}

	/// The expression that turns `out` into what the function returns.
	fn lift(&mut self, ty: &Type) -> anyhow::Result<String> {
		Ok(match ty {
			Type::UInt8 | Type::Int8 | Type::UInt16 | Type::UInt32 | Type::Int32 | Type::UInt64 => "out".into(),
			Type::Float32 | Type::Float64 => "out".into(),
			Type::Boolean => "out != 0".into(),
			Type::String => "moq.internal.take_str(out)".into(),
			Type::Object { .. } => {
				self.codec_of(ty, Way::FromRust)?;
				format!("{}.from_raw(out)", self.named(ty).full())
			}
			_ => format!("moq.internal.lift_{}(out)", self.whole(ty, Way::FromRust)?),
		})
	}

	/// The codec for an argument or result that crosses as one buffer.
	fn whole(&mut self, ty: &Type, way: Way) -> anyhow::Result<String> {
		let name = self.codec_of(ty, way)?;
		self.whole[way as usize].insert(name.clone(), ty.clone());
		Ok(name)
	}

	/// The name of the codec for `ty`, noting that it is needed.
	fn codec_of(&mut self, ty: &Type, way: Way) -> anyhow::Result<String> {
		let name = match ty {
			Type::UInt8 => "u8".into(),
			Type::Int8 => "i8".into(),
			Type::UInt16 => "u16".into(),
			Type::UInt32 => "u32".into(),
			Type::Int32 => "i32".into(),
			Type::UInt64 => "u64".into(),
			Type::Float32 => "f32".into(),
			Type::Float64 => "f64".into(),
			Type::Boolean => "bool".into(),
			Type::String => "str".into(),
			Type::Bytes => "bytes".into(),
			Type::Duration => "duration".into(),
			Type::Object { .. } | Type::Record { .. } | Type::Enum { .. } => {
				self.named(ty).full()["moq.".len()..].replace('.', "_").to_snake_case()
			}
			Type::Optional { inner_type } => format!("optional_{}", self.codec_of(inner_type, way)?),
			Type::Sequence { inner_type } => format!("list_{}", self.codec_of(inner_type, way)?),
			Type::Map { key_type, value_type } => {
				format!(
					"map_{}_{}",
					self.codec_of(key_type, way)?,
					self.codec_of(value_type, way)?
				)
			}
			_ => bail!("{ty:?} has no Blood codec yet"),
		};
		if let Some(other) = self.codecs[way as usize].get(&name) {
			ensure!(other == ty, "{other:?} and {ty:?} share the codec name {name}");
		} else {
			self.codecs[way as usize].insert(name.clone(), ty.clone());
			// Whatever it holds needs one too.
			match ty {
				Type::Record { name, .. } => {
					let record = self.ci.get_record_definition(name).unwrap();
					for field in record.fields() {
						self.codec_of(&field.as_type(), way)?;
					}
				}
				Type::Enum { name, .. } => {
					let item = self.ci.get_enum_definition(name).unwrap();
					for field in item.variants().iter().flat_map(|variant| variant.fields()) {
						self.codec_of(&field.as_type(), way)?;
					}
				}
				_ => {}
			}
		}
		Ok(name)
	}

	/// The statements that write `value` to `w`, indented to `depth`.
	fn put(&mut self, value: &str, ty: &Type, depth: usize) -> anyhow::Result<String> {
		let codec = self.codec_of(ty, Way::ToRust)?;
		Ok(match ty {
			_ if is_builtin(ty) => format!("w.put_{codec}({value})"),
			Type::Object { .. } if self.is_linear(ty) => {
				let indent = "    ".repeat(depth);
				format!("w.put_u64({value}.to_raw())\n{indent}{}", self.release(value, ty))
			}
			Type::Object { .. } => format!("w.put_u64({value}.to_raw())"),
			_ if self.is_linear(ty) => format!("write_{codec}(move {value}, mut w)"),
			_ => format!("write_{codec}({value}, mut w)"),
		})
	}

	/// The expression that reads one from `r`.
	fn get(&mut self, ty: &Type) -> anyhow::Result<String> {
		let codec = self.codec_of(ty, Way::FromRust)?;
		Ok(match ty {
			_ if is_builtin(ty) => format!("r.get_{codec}()"),
			Type::Object { .. } => format!("{}.from_raw(r.get_u64())", self.named(ty).full()),
			_ => format!("read_{codec}(mut r)"),
		})
	}

	fn codec(&mut self) -> anyhow::Result<String> {
		// The runtime reads an error itself.
		let error = self
			.ci
			.get_enum_definition("MoqError")
			.context("moq-ffi has no MoqError")?;
		self.codec_of(&error.as_type(), Way::FromRust)?;

		let mut out = format!("{HEADER}namespace moq.internal\n");
		let (codecs, whole) = (self.codecs.clone(), self.whole.clone());
		for (name, ty) in &whole[Way::ToRust as usize] {
			let (mode, param) = self.codec_param(ty)?;
			let put = self.put("given", ty, 1)?;
			writeln!(
				out,
				"\npub fn lower_{name}({mode}given: {param}) -> Buffer needs {{ moq.Native }} {{\n\
				 \x20   let w = Writer.new()\n    {put}\n    w.finish()\n}}"
			)?;
		}
		for (name, ty) in &whole[Way::FromRust as usize] {
			let (owned, get) = (self.owned(ty)?, self.get(ty)?);
			writeln!(
				out,
				"\npub fn lift_{name}(buffer: Buffer) -> {owned} needs {{ moq.Native }} {{\n\
				 \x20   let r = Reader.new(buffer)\n    let value = {get}\n    r.finish()\n    value\n}}"
			)?;
		}
		let inline = |ty: &Type| matches!(ty, Type::Object { .. }) || is_builtin(ty);
		for (name, ty) in codecs[Way::ToRust as usize].iter().filter(|(_, ty)| !inline(ty)) {
			let (mode, param) = self.codec_param(ty)?;
			let needs = if self.calls_rust(ty) {
				" needs { moq.Native }"
			} else {
				""
			};
			writeln!(
				out,
				"\npub fn write_{name}({mode}given: {param}, mut w: Writer){needs} {{"
			)?;
			self.write_body(&mut out, ty)?;
			writeln!(out, "}}")?;
		}
		for (name, ty) in codecs[Way::FromRust as usize].iter().filter(|(_, ty)| !inline(ty)) {
			let owned = self.owned(ty)?;
			writeln!(
				out,
				"\npub fn read_{name}(mut r: Reader) -> {owned} needs {{ moq.Native }} {{"
			)?;
			self.read_body(&mut out, ty)?;
			writeln!(out, "}}")?;
		}
		ensure!(codecs == self.codecs, "a codec was found while writing the codecs");
		Ok(out)
	}

	/// How a codec takes the value it writes.
	fn codec_param(&self, ty: &Type) -> anyhow::Result<(&'static str, String)> {
		Ok(match ty {
			_ if self.is_linear(ty) => ("move ", self.owned(ty)?),
			Type::Sequence { inner_type } => ("", format!("[{}]", self.owned(inner_type)?)),
			Type::Bytes => ("", "[u8]".to_string()),
			_ => ("", self.owned(ty)?),
		})
	}

	/// Whether writing `ty` asks Rust for a reference to an object.
	fn calls_rust(&self, ty: &Type) -> bool {
		match ty {
			Type::Object { .. } => true,
			Type::Record { name, .. } => {
				let record = self.ci.get_record_definition(name).unwrap();
				record.fields().iter().any(|field| self.calls_rust(&field.as_type()))
			}
			Type::Enum { name, .. } => {
				let item = self.ci.get_enum_definition(name).unwrap();
				let mut fields = item.variants().iter().flat_map(|variant| variant.fields());
				fields.any(|field| self.calls_rust(&field.as_type()))
			}
			Type::Optional { inner_type } | Type::Sequence { inner_type } => self.calls_rust(inner_type),
			Type::Map { value_type, .. } => self.calls_rust(value_type),
			_ => false,
		}
	}

	fn write_body(&mut self, out: &mut String, ty: &Type) -> anyhow::Result<()> {
		let linear = self.is_linear(ty);
		let take = if linear { "move " } else { "" };
		match ty {
			Type::Record { name, .. } => {
				let record = self.ci.get_record_definition(name).unwrap();
				let fields: Vec<_> = record.fields().iter().map(|field| names::ident(field.name())).collect();
				if linear {
					writeln!(
						out,
						"    let {} {{ {} }} = given",
						self.named(ty).full(),
						fields.join(", ")
					)?;
				}
				for (field, name) in record.fields().iter().zip(fields) {
					let value = if linear { name } else { format!("given.{name}") };
					writeln!(out, "    {}", self.put(&value, &field.as_type(), 1)?)?;
				}
			}
			Type::Enum { name, .. } => {
				let item = self.ci.get_enum_definition(name).unwrap();
				writeln!(out, "    match {take}given {{")?;
				for (index, variant) in item.variants().iter().enumerate() {
					let name = names::variant(variant.name());
					let fields: Vec<_> = variant
						.fields()
						.iter()
						.map(|field| names::ident(field.name()))
						.collect();
					if fields.is_empty() {
						writeln!(out, "        .{name} => w.put_len({})", index + 1)?;
						continue;
					}
					writeln!(out, "        .{name} {{ {} }} => {{", fields.join(", "))?;
					writeln!(out, "            w.put_len({})", index + 1)?;
					for (field, name) in variant.fields().iter().zip(fields) {
						writeln!(out, "            {}", self.put(&name, &field.as_type(), 3)?)?;
					}
					writeln!(out, "        }}")?;
				}
				writeln!(out, "    }}")?;
			}
			Type::Optional { inner_type } => {
				let put = self.put("inner", inner_type, 3)?;
				writeln!(out, "    match {take}given {{")?;
				writeln!(out, "        .Some(inner) => {{")?;
				writeln!(out, "            w.put_bool(true)\n            {put}\n        }}")?;
				writeln!(out, "        .None => w.put_bool(false)\n    }}")?;
			}
			Type::Sequence { inner_type } => {
				let put = self.put("item", inner_type, 2)?;
				writeln!(
					out,
					"    w.put_len(given.len())\n    for item in given {{\n        {put}\n    }}"
				)?;
			}
			Type::Map { key_type, value_type } => {
				let (key, item) = (self.put("key", key_type, 2)?, self.put("item", value_type, 2)?);
				writeln!(out, "    w.put_len(given.len())\n    given.for_each {{ key, item =>")?;
				writeln!(out, "        {key}\n        {item}\n    }}")?;
			}
			_ => unreachable!("{ty:?} has no codec body"),
		}
		Ok(())
	}

	fn read_body(&mut self, out: &mut String, ty: &Type) -> anyhow::Result<()> {
		// Field expressions run in the order they are written, which is the order Rust wrote them.
		match ty {
			Type::Record { name, .. } => {
				let record = self.ci.get_record_definition(name).unwrap();
				let mut names = Vec::new();
				for field in record.fields() {
					let name = names::ident(field.name());
					writeln!(out, "    let {name} = {}", self.get(&field.as_type())?)?;
					names.push(name);
				}
				writeln!(out, "    {} {{ {} }}", self.named(ty).full(), names.join(", "))?;
			}
			Type::Enum { name, .. } => {
				let item = self.ci.get_enum_definition(name).unwrap();
				let full = self.named(ty).full();
				writeln!(out, "    let variant = r.get_len()")?;
				writeln!(out, "    match variant {{")?;
				for (index, variant) in item.variants().iter().enumerate() {
					let name = names::variant(variant.name());
					let index = index + 1;
					if variant.fields().is_empty() {
						writeln!(out, "        {index} => .{name},")?;
						continue;
					}
					writeln!(out, "        {index} => {{")?;
					let mut names = Vec::new();
					for field in variant.fields() {
						let name = names::ident(field.name());
						writeln!(out, "            let {name} = {}", self.get(&field.as_type())?)?;
						names.push(name);
					}
					writeln!(out, "            .{name} {{ {} }}\n        }}", names.join(", "))?;
				}
				writeln!(out, "        _ => {{")?;
				writeln!(out, "            moq.Native.panicked(\"{full} has no such variant\")")?;
				writeln!(
					out,
					"            read_{}(mut r)\n        }}\n    }}",
					self.codec_of(ty, Way::FromRust)?
				)?;
			}
			Type::Optional { inner_type } => {
				let get = self.get(inner_type)?;
				writeln!(out, "    if r.get_bool() {{ .Some({get}) }} else {{ .None }}")?;
			}
			Type::Sequence { inner_type } => {
				let get = self.get(inner_type)?;
				writeln!(out, "    let list: {} = []", self.owned(ty)?)?;
				writeln!(out, "    for _ in 0..r.get_len() {{ list.push({get}) }}\n    list")?;
			}
			Type::Map { key_type, value_type } => {
				let (key, item) = (self.get(key_type)?, self.get(value_type)?);
				writeln!(out, "    let map: {} = Map.new()", self.owned(ty)?)?;
				writeln!(out, "    for _ in 0..r.get_len() {{")?;
				writeln!(out, "        let key = {key}\n        let item = {item}")?;
				writeln!(out, "        map.insert(move key, move item)\n    }}\n    map")?;
			}
			_ => unreachable!("{ty:?} has no codec body"),
		}
		Ok(())
	}

	/// Every foreign call, as one service an application provides.
	fn native(&self) -> anyhow::Result<String> {
		let mut out = format!("{HEADER}namespace moq\n\n");
		out.push_str(
			"/// The native library. A program provides it once, around everything that uses this package:\n\
			 /// `provide { moq.Native } { .. }`. Its operations are the C ABI the rest of the package wraps, and\n\
			 /// calling one directly skips every check that makes the package safe.\n\
			 pub shareable extern service Native {\n\
			 \x20   fn buffer_new(bytes: [u8]) -> moq.internal.Buffer = \"moq_blood_buffer_new\"\n\
			 \x20   fn buffer_take(move buffer: moq.internal.Buffer, mut out: [u8]) = \"moq_blood_buffer_take\"\n\
			 \x20   fn panicked(message: [u8]) = \"moq_blood_panicked\"\n\
			 \x20   fn stop() = \"moq_ffi_shutdown\"\n",
		);
		for kind in ["void", "i8", "u64", "rust_buffer"] {
			writeln!(
				out,
				"    fn future_poll_{kind}(future: u64, token: u64) = \"moq_blood_poll_{kind}\""
			)?;
		}
		let mut futures = BTreeMap::new();
		for object in self.ci.object_definitions() {
			if self.constants.contains(object.name()) {
				let traits = object.uniffi_trait_methods();
				for ctor in object.constructors() {
					self.op(&mut out, ctor.ffi_func())?;
				}
				for method in object.methods() {
					self.op(&mut out, method.ffi_func())?;
				}
				if self.returns(object) {
					self.op(&mut out, object.ffi_object_clone())?;
					self.op(&mut out, object.ffi_object_free())?;
					self.op(&mut out, traits.eq_eq.context("no equality")?.ffi_func())?;
				}
				continue;
			}
			self.op(&mut out, object.ffi_object_clone())?;
			self.op(&mut out, object.ffi_object_free())?;
			for ctor in object.constructors() {
				self.op(&mut out, ctor.ffi_func())?;
				self.future(&mut futures, ctor)?;
			}
			for method in object.methods() {
				self.op(&mut out, method.ffi_func())?;
				self.future(&mut futures, method)?;
			}
			let traits = object.uniffi_trait_methods();
			for method in [traits.debug_fmt, traits.display_fmt, traits.eq_eq, traits.hash_hash]
				.into_iter()
				.flatten()
			{
				self.op(&mut out, method.ffi_func())?;
			}
		}
		for item in self.ci.enum_definitions() {
			if let Some(display) = item.uniffi_trait_methods().display_fmt {
				self.op(&mut out, display.ffi_func())?;
			}
		}
		for function in self.ci.function_definitions() {
			self.op(&mut out, function.ffi_func())?;
			self.future(&mut futures, function)?;
		}
		for function in futures.values() {
			self.op(&mut out, function)?;
		}
		out.push_str("}\n");
		Ok(out)
	}

	/// Note the calls a function's kind of future needs.
	fn future(&self, futures: &mut BTreeMap<String, FfiFunction>, callable: &dyn Callable) -> anyhow::Result<()> {
		if callable.is_async() {
			let kind = callable.return_type().map(FfiType::from);
			for function in [
				self.ci.ffi_rust_future_complete(kind.clone()),
				self.ci.ffi_rust_future_free(kind),
			] {
				futures.insert(function.name().to_string(), function);
			}
		}
		Ok(())
	}

	fn op(&self, out: &mut String, function: &FfiFunction) -> anyhow::Result<()> {
		let mut params = Vec::new();
		for argument in function.arguments() {
			let (mode, ty) = ffi_type(&argument.type_())?;
			params.push(format!("{mode}{}: {ty}", names::ident(argument.name())));
		}
		if function.has_rust_call_status_arg() {
			params.push("mut status: moq.internal.Status".to_string());
		}
		let returns = match function.return_type() {
			Some(ty) => format!(" -> {}", ffi_type(ty)?.1),
			None => String::new(),
		};
		writeln!(
			out,
			"    fn {}({}){returns} = \"{}\"",
			op_name(function),
			params.join(", "),
			function.name()
		)?;
		Ok(())
	}

	/// A test that the linked library is the one these files describe. UniFFI hashes every
	/// signature, so a stale render or the wrong archive fails here instead of corrupting memory.
	fn checksums(&self) -> String {
		let mut ops = String::new();
		let mut body = String::new();
		for (index, (name, checksum)) in self.ci.iter_checksums().enumerate() {
			let _ = writeln!(ops, "    fn c{index}() -> u16 = \"{name}\"");
			let _ = writeln!(body, "        assert Checksums.c{index}() == {checksum}");
		}
		let contract = self.ci.ffi_uniffi_contract_version();
		format!(
			"{HEADER}namespace moq.internal\n\n\
			 extern service Checksums {{\n    fn contract() -> u32 = \"{}\"\n{ops}}}\n\n\
			 test \"the library is the one these bindings were rendered from\" {{\n\
			 \x20   provide {{ Checksums }} {{\n        assert Checksums.contract() == {}\n{body}    }}\n}}\n",
			contract.name(),
			self.ci.uniffi_contract_version(),
		)
	}
}

/// Whether every constructor is a constant, and nothing but its name can be asked of it.
fn is_constant(object: &Object) -> bool {
	!object.constructors().is_empty()
		&& object.uniffi_trait_methods().eq_eq.is_some()
		&& (object.constructors().iter()).all(|ctor| ctor.arguments().is_empty() && !ctor.throws() && !ctor.is_async())
		&& (object.methods().iter()).all(|method| method.name() == "name")
}

fn is_builtin(ty: &Type) -> bool {
	matches!(
		ty,
		Type::UInt8
			| Type::Int8
			| Type::UInt16
			| Type::UInt32
			| Type::Int32
			| Type::UInt64
			| Type::Float32
			| Type::Float64
			| Type::Boolean
			| Type::String
			| Type::Bytes
			| Type::Duration
	)
}

/// The suffix UniFFI gives the calls on a future with this result.
fn future_kind(ci: &ComponentInterface, callable: &dyn Callable) -> anyhow::Result<&'static str> {
	let function = ci.ffi_rust_future_free(callable.return_type().map(FfiType::from));
	["void", "i8", "u64", "rust_buffer"]
		.into_iter()
		.find(|kind| function.name().ends_with(&format!("_free_{kind}")))
		.with_context(|| format!("shim.c polls no future freed by {}", function.name()))
}

/// What the `moq.Native` service calls a foreign function.
fn op_name(function: &FfiFunction) -> String {
	let name = function.name();
	let name = name.strip_prefix("uniffi_moq_ffi_fn_").unwrap_or(name);
	name.strip_prefix("ffi_moq_ffi_").unwrap_or(name).to_string()
}

fn ffi_type(ty: &FfiType) -> anyhow::Result<(&'static str, &'static str)> {
	Ok(match ty {
		FfiType::UInt8 => ("", "u8"),
		FfiType::Int8 => ("", "i8"),
		FfiType::UInt16 => ("", "u16"),
		FfiType::UInt32 => ("", "u32"),
		FfiType::Int32 => ("", "i32"),
		FfiType::UInt64 | FfiType::Handle => ("", "u64"),
		FfiType::Float32 => ("", "f32"),
		FfiType::Float64 => ("", "f64"),
		FfiType::RustBuffer(_) => ("move ", "moq.internal.Buffer"),
		_ => bail!("{ty:?} has no Blood type at the C ABI yet"),
	})
}
