//! Parameter expressions: any number in the document may be a string like "=width / 2 + 0.1".
use anyhow::{Result, anyhow, bail};
use serde_json::{Map, Number, Value};
use std::collections::BTreeMap;

pub type Params = BTreeMap<String, f64>;

/// Replaces every "=expr" string inside `v` by its number.
pub fn resolve(v: &Value, params: &Params) -> Result<Value> {
    Ok(match v {
        Value::String(s) => match s.strip_prefix('=') {
            Some(e) => number(eval(e, &mut |n| lookup(params, n))?),
            None => v.clone(),
        },
        Value::Array(a) => {
            let mut out = Vec::with_capacity(a.len());
            for v in a {
                match v.as_object().filter(|o| o.contains_key("for")) {
                    Some(o) => each(o, params, &mut out)?,
                    None => out.push(resolve(v, params)?),
                }
            }
            Value::Array(out)
        }
        Value::Object(o) => {
            Value::Object(o.iter().map(|(k, v)| Ok((k.clone(), resolve(v, params)?))).collect::<Result<Map<_, _>>>()?)
        }
        v => v.clone(),
    })
}

/// {"for": "i", "count": 24, "value": …} inside a list stands for `count` elements with i = 0, 1, 2…
fn each(o: &Map<String, Value>, params: &Params, out: &mut Vec<Value>) -> Result<()> {
    let (Some(name), Some(value), 3) = (o["for"].as_str(), o.get("value"), o.len()) else {
        bail!("a loop in a list looks like {{\"for\": \"i\", \"count\": 24, \"value\": [\"=cos(i*15)\", \"=sin(i*15)\"]}}");
    };
    let count = resolve(&o["count"], params)?.as_u64().filter(|n| *n <= 20_000);
    let count = count.ok_or_else(|| anyhow!("count of a loop must be a whole number up to 20000"))?;
    let mut inner = params.clone();
    for i in 0..count {
        inner.insert(name.into(), i as f64);
        out.push(resolve(value, &inner)?);
        if out.len() > 200_000 {
            bail!("the loops in this list make too many elements");
        }
    }
    Ok(())
}

/// Writes a loop variable into a command: `=…i…` gets the number, `{…}` in other text is computed.
pub fn substitute(v: &mut Value, name: &str, i: f64, params: &Params) -> Result<()> {
    match v {
        Value::Array(a) => a.iter_mut().try_for_each(|v| substitute(v, name, i, params)),
        // An inner loop over the same name hides the outer one.
        Value::Object(o) if o.get("for").is_some_and(|f| f == name) => substitute(&mut o["count"], name, i, params),
        Value::Object(o) => o.values_mut().try_for_each(|v| substitute(v, name, i, params)),
        Value::String(s) => {
            if let Some(e) = s.strip_prefix('=') {
                let mut out = String::from("=");
                let mut word = String::new();
                for c in e.chars().chain(['\0']) {
                    if c.is_ascii_alphanumeric() || c == '_' || c == '.' {
                        word.push(c);
                        continue;
                    }
                    out += &if word == name { format!("({i})") } else { std::mem::take(&mut word) };
                    word.clear();
                    if c != '\0' {
                        out.push(c);
                    }
                }
                *s = out;
            } else {
                let mut out = String::new();
                let mut rest = s.as_str();
                while let Some((before, (inside, after))) = rest.split_once('{').and_then(|(b, r)| Some((b, r.split_once('}')?))) {
                    let n = eval(inside, &mut |n| if n == name { Ok(i) } else { lookup(params, n) });
                    out += before;
                    match n {
                        Ok(n) => out += &n.to_string(),
                        Err(_) => out += &format!("{{{inside}}}"), // text of an outer loop, or plain braces
                    }
                    rest = after;
                }
                *s = out + rest;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Whole numbers become integers so that they also fit integer fields such as `segments`.
fn number(x: f64) -> Value {
    if x.fract() == 0.0 && x.abs() < 1e15 {
        Value::from(x as i64)
    } else {
        Number::from_f64(x).map_or(Value::Null, Value::Number)
    }
}

fn lookup(params: &Params, name: &str) -> Result<f64> {
    params.get(name).copied().ok_or_else(|| {
        let known: Vec<_> = params.keys().map(String::as_str).collect();
        anyhow!("unknown parameter '{name}' (defined: {})", if known.is_empty() { "none".into() } else { known.join(", ") })
    })
}

/// Evaluates document parameters, which may refer to each other.
pub fn eval_params(defs: &BTreeMap<String, Value>) -> Result<Params> {
    fn get(name: &str, defs: &BTreeMap<String, Value>, out: &mut Params, path: &mut Vec<String>) -> Result<f64> {
        if let Some(&v) = out.get(name) {
            return Ok(v);
        }
        if path.iter().any(|p| p == name) {
            bail!("parameters refer to each other in a circle: {} -> {name}", path.join(" -> "));
        }
        // The time, for motion written as a formula. It stands still outside of the timeline.
        if name == "t" && !defs.contains_key("t") {
            return Ok(0.0);
        }
        let def = defs.get(name).ok_or_else(|| anyhow!("unknown parameter '{name}'"))?;
        path.push(name.to_string());
        let v = match def {
            Value::Number(n) => n.as_f64().unwrap_or(0.0),
            Value::String(s) => eval(s.trim_start_matches('='), &mut |n| get(n, defs, out, path))
                .map_err(|e| anyhow!("parameter '{name}': {e}"))?,
            _ => bail!("parameter '{name}' must be a number or an \"=expression\""),
        };
        path.pop();
        out.insert(name.to_string(), v);
        Ok(v)
    }
    let mut out = Params::new();
    for name in defs.keys() {
        get(name, defs, &mut out, &mut vec![])?;
    }
    out.entry("t".into()).or_insert(0.0);
    Ok(out)
}

pub fn eval(src: &str, var: &mut dyn FnMut(&str) -> Result<f64>) -> Result<f64> {
    let mut p = Parser { s: src.as_bytes(), i: 0, depth: 0, var };
    let v = p.sum()?;
    if p.peek().is_some() {
        bail!("unexpected '{}' in expression '{src}'", &src[p.i..]);
    }
    if !v.is_finite() {
        bail!("expression '{src}' is not a finite number");
    }
    Ok(v)
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
    depth: u32,
    var: &'a mut dyn FnMut(&str) -> Result<f64>,
}

impl Parser<'_> {
    fn peek(&mut self) -> Option<u8> {
        while self.s.get(self.i).is_some_and(u8::is_ascii_whitespace) {
            self.i += 1;
        }
        self.s.get(self.i).copied()
    }

    fn eat(&mut self, c: u8) -> bool {
        let hit = self.peek() == Some(c);
        self.i += hit as usize;
        hit
    }

    fn sum(&mut self) -> Result<f64> {
        let mut v = self.product()?;
        loop {
            if self.eat(b'+') {
                v += self.product()?;
            } else if self.eat(b'-') {
                v -= self.product()?;
            } else {
                return Ok(v);
            }
        }
    }

    fn product(&mut self) -> Result<f64> {
        let mut v = self.unary()?;
        loop {
            if self.eat(b'*') {
                v *= self.unary()?;
            } else if self.eat(b'/') {
                v /= self.unary()?;
            } else if self.eat(b'%') {
                v = v.rem_euclid(self.unary()?);
            } else {
                return Ok(v);
            }
        }
    }

    fn unary(&mut self) -> Result<f64> {
        self.depth += 1;
        if self.depth > 100 {
            bail!("expression is nested too deeply");
        }
        let v = if self.eat(b'-') {
            -self.unary()?
        } else {
            let base = self.atom()?;
            if self.eat(b'^') { base.powf(self.unary()?) } else { base }
        };
        self.depth -= 1;
        Ok(v)
    }

    fn atom(&mut self) -> Result<f64> {
        if self.eat(b'(') {
            let v = self.sum()?;
            if !self.eat(b')') {
                bail!("missing ')'");
            }
            return Ok(v);
        }
        let start = match self.peek() {
            Some(c) if c.is_ascii_alphanumeric() || c == b'_' || c == b'.' => self.i,
            Some(c) => bail!("unexpected '{}' in expression", c as char),
            None => bail!("expression ends too early"),
        };
        let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'.';
        while self.s.get(self.i).copied().is_some_and(word) {
            self.i += 1;
        }
        let name = std::str::from_utf8(&self.s[start..self.i])?;
        if name.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
            return name.parse().map_err(|_| anyhow!("'{name}' is not a number"));
        }
        if !self.eat(b'(') {
            return if name == "pi" { Ok(std::f64::consts::PI) } else { (self.var)(name) };
        }
        let mut a = vec![self.sum()?];
        while self.eat(b',') {
            a.push(self.sum()?);
        }
        if !self.eat(b')') {
            bail!("missing ')' after {name}(");
        }
        Ok(match (name, a.as_slice()) {
            ("sin", [x]) => x.to_radians().sin(),
            ("cos", [x]) => x.to_radians().cos(),
            ("tan", [x]) => x.to_radians().tan(),
            ("atan2", [y, x]) => y.atan2(*x).to_degrees(),
            ("sqrt", [x]) => x.sqrt(),
            ("abs", [x]) => x.abs(),
            ("floor", [x]) => x.floor(),
            ("ceil", [x]) => x.ceil(),
            ("round", [x]) => x.round(),
            ("min", [x, y]) => x.min(*y),
            ("max", [x, y]) => x.max(*y),
            _ => bail!(
                "unknown function {name}() with {} arguments (have sin cos tan atan2 in degrees, sqrt abs floor ceil round min max)",
                a.len()
            ),
        })
    }
}
