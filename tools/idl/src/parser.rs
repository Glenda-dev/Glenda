//! Syntax pass. All declarations are collected before resolving references.

use super::*;
use heck::ToUpperCamelCase;
use nom::IResult;
use nom::branch::alt;
use nom::bytes::complete::{tag, take_while1};
use nom::character::complete::one_of;
use nom::combinator::recognize;

#[derive(Default)]
pub(crate) struct Compiler {
    catalog: Catalog,
    permissions: BTreeMap<(String, String, String), Vec<String>>,
}

impl Compiler {
    pub fn add(&mut self, source: &str) -> Result<()> {
        let mut input = Parser { rest: source };
        input.file(self).map_err(|err| {
            let prefix = &source[..source.len() - input.rest.len()];
            let line =
                prefix.lines().count() + usize::from(prefix.ends_with('\n') || prefix.is_empty());
            let column = prefix.rsplit('\n').next().unwrap_or("").chars().count() + 1;
            anyhow::anyhow!("line {line}, column {column}: {err:#}")
        })
    }

    pub fn finish(mut self) -> Result<Catalog> {
        for ((id, protocol, set), names) in self.permissions {
            let proto = self
                .catalog
                .libraries
                .get_mut(&id)
                .and_then(|lib| lib.protocols.get_mut(&protocol))
                .with_context(|| format!("{id}: unknown local protocol {protocol}"))?;
            let mut ids = BTreeSet::new();
            for name in names {
                let (&number, _) = proto
                    .methods
                    .iter()
                    .find(|(_, m)| m.name == name)
                    .with_context(|| format!("{id}: unknown method {protocol}.{name}"))?;
                ensure!(
                    ids.insert(number),
                    "{id}: duplicate entry in {protocol}.{set}"
                );
            }
            proto.rights.insert(set, ids.into_iter().collect());
        }
        self.catalog.validate()?;
        Ok(self.catalog)
    }
}

fn token(source: &str) -> IResult<&str, &str> {
    alt((
        tag("->"),
        take_while1(|ch: char| ch.is_ascii_alphanumeric() || ch == '_'),
        recognize(one_of("(){}<>,.=@[]!+-")),
    ))(source)
}

fn scalar(s: &str) -> bool {
    matches!(
        s,
        "u8" | "u16" | "u32" | "u64" | "i8" | "i16" | "i32" | "i64" | "bool"
    )
}

fn reserved(s: &str) -> bool {
    scalar(s)
        || matches!(
            s,
            "library"
                | "using"
                | "as"
                | "struct"
                | "enum"
                | "error"
                | "protocol"
                | "rights"
                | "reserved"
                | "in"
                | "out"
                | "borrow"
                | "client"
                | "grant"
                | "bytes"
                | "array"
                | "cap"
        )
}

struct Parser<'a> {
    rest: &'a str,
}

impl<'a> Parser<'a> {
    fn skip(&mut self) {
        loop {
            self.rest = self.rest.trim_start();
            if !self.rest.starts_with("//") {
                break;
            }
            self.rest = self.rest.split_once('\n').map_or("", |(_, rest)| rest);
        }
    }

    fn next(&mut self) -> Result<&'a str> {
        self.skip();
        ensure!(!self.rest.is_empty(), "unexpected end of file");
        let Ok((rest, word)) = token(self.rest) else {
            bail!("invalid character {:?}", self.rest.chars().next().unwrap());
        };
        self.rest = rest;
        Ok(word)
    }

    fn take(&mut self, expected: &str) -> bool {
        self.skip();
        if let Ok((rest, word)) = token(self.rest)
            && word == expected
        {
            self.rest = rest;
            return true;
        }
        false
    }

    fn expect(&mut self, expected: &str) -> Result<()> {
        let actual = self.next()?;
        ensure!(actual == expected, "expected '{expected}', got '{actual}'");
        Ok(())
    }

    fn number(&mut self) -> Result<u32> {
        let word = self.next()?;
        word.parse()
            .with_context(|| format!("expected a decimal u32, got '{word}'"))
    }

    fn positive(&mut self) -> Result<u32> {
        let n = self.number()?;
        ensure!(n > 0, "expected a positive integer");
        Ok(n)
    }

    fn lower(&mut self) -> Result<String> {
        let name = self.next()?;
        ensure!(
            !reserved(name)
                && name.as_bytes()[0].is_ascii_lowercase()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
            "invalid or reserved identifier '{name}'"
        );
        Ok(name.to_owned())
    }

    fn upper(&mut self) -> Result<String> {
        let name = self.next()?;
        ensure!(
            name.as_bytes()[0].is_ascii_uppercase()
                && name.bytes().all(|b| b.is_ascii_alphanumeric()),
            "expected an UpperCamelCase identifier, got '{name}'"
        );
        Ok(name.to_owned())
    }

    fn reference(&mut self) -> Result<String> {
        self.skip();
        if self.rest.starts_with(|ch: char| ch.is_ascii_lowercase()) {
            let alias = self.lower()?;
            self.expect(".")?;
            Ok(format!("{alias}.{}", self.upper()?))
        } else {
            self.upper()
        }
    }

    fn library_id(&mut self) -> Result<String> {
        let mut name = self.lower()?;
        while self.take(".") {
            name.push('.');
            name.push_str(&self.lower()?);
        }
        self.expect("@")?;
        let major = self.next()?;
        self.expect(".")?;
        let minor = self.next()?;
        self.expect(".")?;
        let patch = self.next()?;
        let version = Version::parse(&format!("{major}.{minor}.{patch}"))?;
        Ok(format!("{name}@{version}"))
    }

    fn rights_name(&mut self) -> Result<String> {
        let mut name = self.lower()?;
        while self.take("-") {
            name.push('-');
            name.push_str(&self.lower()?);
        }
        Ok(name)
    }

    fn file(&mut self, compiler: &mut Compiler) -> Result<()> {
        self.expect("library")?;
        let id = self.library_id()?;
        let lib = compiler.catalog.libraries.entry(id.clone()).or_default();
        while self.take("using") {
            let target = self.library_id()?;
            self.expect("as")?;
            let alias = self.lower()?;
            if let Some(previous) = lib.imports.insert(alias.clone(), target.clone()) {
                ensure!(previous == target, "conflicting alias {alias}");
            }
        }
        loop {
            self.skip();
            if self.rest.is_empty() {
                return Ok(());
            }
            let kind = self.next()?;
            let name = self.upper()?;
            if kind == "rights" {
                self.expect(".")?;
                let set = self.rights_name()?;
                self.expect("=")?;
                self.expect("{")?;
                let mut methods = vec![self.lower()?];
                while self.take(",") {
                    methods.push(self.lower()?);
                }
                self.expect("}")?;
                let key = (id.clone(), name, set);
                ensure!(
                    compiler.permissions.insert(key, methods).is_none(),
                    "duplicate rights declaration"
                );
                continue;
            }
            ensure!(
                !lib.types.contains_key(&name) && !lib.protocols.contains_key(&name),
                "duplicate declaration {name} in {id}"
            );
            self.expect("{")?;
            let def = match kind {
                "struct" => {
                    let fields = self.fields("}", false)?;
                    ensure!(!fields.is_empty(), "empty struct {name}");
                    Definition::Struct(fields)
                }
                "enum" | "error" => {
                    let mut items = BTreeMap::new();
                    let mut used = BTreeSet::new();
                    loop {
                        let key = self.upper()?;
                        self.expect("=")?;
                        let number = self.number()?;
                        if kind == "error" {
                            ensure!(
                                (1..=i32::MAX as u32).contains(&number),
                                "invalid error number {number}"
                            );
                        }
                        ensure!(
                            items.insert(key, number).is_none() && used.insert(number),
                            "duplicate member or value in {name}"
                        );
                        if !self.take(",") {
                            break;
                        }
                    }
                    self.expect("}")?;
                    if kind == "enum" {
                        Definition::Enum(items)
                    } else {
                        Definition::Error(items)
                    }
                }
                "protocol" => {
                    let proto = self
                        .protocol()
                        .with_context(|| format!("protocol {name}"))?;
                    lib.protocols.insert(name, proto);
                    continue;
                }
                _ => bail!("unknown declaration '{kind}'"),
            };
            lib.types.insert(name, def);
        }
    }

    fn protocol(&mut self) -> Result<Protocol> {
        let mut protocol = Protocol::default();
        let mut names = BTreeSet::new();
        while !self.take("}") {
            let reserved = self.take("reserved");
            let number = self.positive()?;
            ensure!(
                !protocol.methods.contains_key(&number) && !protocol.reserved.contains(&number),
                "duplicate or reserved method number {number}"
            );
            if reserved {
                protocol.reserved.insert(number);
                continue;
            }
            let name = self.lower()?;
            ensure!(
                names.insert(name.to_upper_camel_case()),
                "duplicate generated method {name}"
            );
            self.expect("(")?;
            let params = self.fields(")", true)?;
            self.expect("->")?;
            let result = if self.take("(") {
                self.expect(")")?;
                Type::Empty
            } else if self.take("grant") {
                self.client(true)?
            } else {
                self.value(0)?
            };
            let errors = if self.take("!") {
                Some(self.reference()?)
            } else {
                None
            };
            let retry = if self.take("[") {
                let retry = match self.next()? {
                    "idempotent" => Retry::Idempotent,
                    "deduplicated" => Retry::Deduplicated,
                    attr => bail!("unknown retry attribute {attr}"),
                };
                self.expect("]")?;
                retry
            } else {
                Retry::Never
            };
            protocol.methods.insert(
                number,
                Method {
                    name,
                    params,
                    result,
                    errors,
                    retry,
                    operation_id: false,
                    request_bytes: 0,
                    reply_bytes: 0,
                    short: false,
                    call: false,
                },
            );
        }
        Ok(protocol)
    }

    fn fields(&mut self, end: &str, params: bool) -> Result<Vec<Field>> {
        let mut fields = Vec::new();
        let mut names = BTreeSet::new();
        if self.take(end) {
            return Ok(fields);
        }
        loop {
            let name = self.lower()?;
            ensure!(
                names.insert(name.to_upper_camel_case()),
                "duplicate generated field {name}"
            );
            let ty = if params && self.take("borrow") {
                if self.take("cap") {
                    self.expect("<")?;
                    let object = self.upper()?;
                    self.expect(",")?;
                    let mut rights = BTreeSet::new();
                    loop {
                        ensure!(rights.insert(self.upper()?), "duplicate capability right");
                        if !self.take("+") {
                            break;
                        }
                    }
                    self.expect(">")?;
                    Type::Cap { object, rights }
                } else {
                    self.client(false)?
                }
            } else if params && self.take("in") {
                self.buffer(Direction::In)?
            } else if params && self.take("out") {
                self.buffer(Direction::Out)?
            } else {
                self.value(0)?
            };
            fields.push(Field {
                name,
                ty,
                offset: 0,
                bytes: 0,
            });
            if !self.take(",") {
                break;
            }
        }
        self.expect(end)?;
        Ok(fields)
    }

    fn buffer(&mut self, direction: Direction) -> Result<Type> {
        self.expect("bytes")?;
        self.expect("[")?;
        let count = self.lower()?;
        self.expect("]")?;
        Ok(Type::Buffer { direction, count })
    }

    fn client(&mut self, grant: bool) -> Result<Type> {
        self.expect("client")?;
        self.expect("<")?;
        let protocol = self.reference()?;
        self.expect(",")?;
        let rights = self.rights_name()?;
        self.expect(">")?;
        Ok(if grant {
            Type::Grant { protocol, rights }
        } else {
            Type::Client { protocol, rights }
        })
    }

    fn value(&mut self, depth: u32) -> Result<Type> {
        ensure!(depth < 64, "nested array depth exceeds compiler capacity");
        if self.take("bytes") {
            self.expect("[")?;
            let n = self.positive()?;
            self.expect("]")?;
            return Ok(Type::Array(Box::new(Type::Scalar("u8".to_string())), n));
        }
        if self.take("array") {
            self.expect("<")?;
            let item = self.value(depth + 1)?;
            self.expect(",")?;
            let n = self.positive()?;
            self.expect(">")?;
            return Ok(Type::Array(Box::new(item), n));
        }
        self.skip();
        if let Ok((rest, name)) = token(self.rest)
            && scalar(name)
        {
            self.rest = rest;
            return Ok(Type::Scalar(name.to_owned()));
        }
        Ok(Type::Named(self.reference()?))
    }
}
