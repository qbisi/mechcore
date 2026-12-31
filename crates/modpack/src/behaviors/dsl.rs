//! Source syntax only. Lower to the same structured rules consumed by `rules_file` and RPC.
use crate::skills::is_valid_skill_slug;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

type Result<T> = std::result::Result<T, String>;
type Object = Map<String, Value>;

#[derive(Default)]
struct Parser<'a> {
    tokens: Vec<(&'a str, usize)>,
    pos: usize,
    line: usize,
    movement: bool,
    params: Object,
    defaults: Object,
    locals: Object,
    aliases: Object,
    rules: BTreeMap<String, Vec<Value>>,
    used: BTreeSet<String>,
    expanded: usize,
}

pub(crate) fn parse(text: &str) -> Result<Value> {
    let mut p = Parser::default();
    for (index, line) in text.lines().enumerate() {
        let mut s = line.trim();
        while !s.is_empty() && !s.starts_with("//") && !s.starts_with('#') {
            let n = if s.starts_with('"') {
                let mut escape = false;
                let end = s
                    .char_indices()
                    .skip(1)
                    .find(|&(_, c)| {
                        let done = c == '"' && !escape;
                        escape = c == '\\' && !escape;
                        done
                    })
                    .ok_or_else(|| format!("line {}: unterminated string", index + 1))?;
                end.0 + 1
            } else if let Some(op) = ["->", "==", "!=", "<=", ">=", "&&", "||", "+=", "-="]
                .into_iter()
                .find(|op| s.starts_with(op))
            {
                op.len()
            } else {
                let n = s
                    .bytes()
                    .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.'))
                    .count();
                if n == 0 {
                    s.chars().next().unwrap().len_utf8()
                } else {
                    n
                }
            };
            p.tokens.push((&s[..n], index + 1));
            s = s[n..].trim_start();
        }
    }
    let result = p.machine().and_then(|tree| {
        check_tree(&tree, 0)?;
        Ok(tree)
    });
    result.map_err(|e| format!("line {}: {e}", p.line.max(1)))
}

fn insert(obj: &mut Object, k: &str, v: Value) -> Result<()> {
    if obj.insert(k.into(), v).is_some() {
        return Err(format!("duplicate {k:?}"));
    }
    Ok(())
}

impl<'a> Parser<'a> {
    fn peek(&self) -> &'a str {
        self.tokens.get(self.pos).map_or("", |t| t.0)
    }
    fn take(&mut self) -> Result<&'a str> {
        let &(t, l) = self
            .tokens
            .get(self.pos)
            .ok_or("unexpected end of source")?;
        self.pos += 1;
        self.line = l;
        Ok(t)
    }
    fn eat(&mut self, s: &str) -> bool {
        if self.peek() != s {
            return false;
        }
        self.line = self.tokens[self.pos].1;
        self.pos += 1;
        true
    }
    fn expect(&mut self, s: &str) -> Result<()> {
        let t = self.take()?;
        if t == s {
            Ok(())
        } else {
            Err(format!("expected {s:?}, found {t:?}"))
        }
    }
    fn name(&mut self) -> Result<&'a str> {
        let t = self.take()?;
        if is_valid_skill_slug(t) {
            Ok(t)
        } else {
            Err(format!("invalid name {t:?}"))
        }
    }
    fn machine(&mut self) -> Result<Value> {
        self.movement = match self.take()? {
            "movement" => true,
            "skill" => false,
            _ => return Err("expected skill or movement".into()),
        };
        let mut out = Object::new();
        if self.movement {
            out.insert("kind".into(), json!("movement"));
        }
        while self.peek() != "state" {
            let key = self.take()?;
            match key {
                "param" | "var" | "timer" | "let" => self.declare(key)?,
                "initial" | "emp_policy" | "start_phase" => {
                    let value = self.name()?;
                    if key == "initial" && value == "stay" {
                        return Err("reserved state name \"stay\"".into());
                    }
                    insert(&mut out, key, json!(value))?;
                }
                "exposed_actions" | "arrival" | "combat" if self.movement => {
                    insert(&mut out, key, self.value(0)?)?;
                }
                "rule" => {
                    let name = self.name()?;
                    self.expect("{")?;
                    let mut items = Vec::new();
                    while !self.eat("}") {
                        self.expect("on")?;
                        items.push(self.transition()?);
                    }
                    if items.is_empty() || self.rules.insert(name.into(), items).is_some() {
                        return Err(format!("empty or duplicate rule {name}"));
                    }
                }
                _ => return Err(format!("unexpected declaration {key:?}")),
            }
        }
        let mut states = Object::new();
        let mut transitions = Vec::new();
        while self.eat("state") {
            let name = self.name()?;
            if name == "stay" {
                return Err("reserved state name \"stay\"".into());
            }
            let state = self.state(name, &mut transitions)?;
            insert(&mut states, name, state)?;
        }
        if !self.peek().is_empty() {
            return Err(format!("unexpected token {:?}", self.take()?));
        }
        if let Some(rule) = self.rules.keys().find(|k| !self.used.contains(*k)) {
            return Err(format!("unused rule {rule}"));
        }
        for (key, obj) in [
            ("params", &mut self.params),
            ("defaults", &mut self.defaults),
            ("variables", &mut self.locals),
            ("states", &mut states),
        ] {
            if !obj.is_empty() {
                out.insert(key.into(), Value::Object(std::mem::take(obj)));
            }
        }
        out.insert("transitions".into(), Value::Array(transitions));
        Ok(Value::Object(out))
    }
    fn declare(&mut self, key: &str) -> Result<()> {
        let name = self.name()?;
        if self.params.contains_key(name)
            || self.locals.contains_key(name)
            || self.aliases.contains_key(name)
            || matches!(
                name,
                "true" | "false" | "null" | "advance" | "steps" | "exact"
            )
        {
            return Err(format!("duplicate or reserved name {name}"));
        }
        if key == "let" {
            self.expect("=")?;
            if self.movement {
                return Err("movement transitions do not accept guards".into());
            }
            let guard = self.guard(0, 0)?;
            check_tree(&guard, 0)?;
            return insert(&mut self.aliases, name, guard);
        }
        let ty = if key == "timer" {
            "timer"
        } else {
            self.expect(":")?;
            self.name()?
        };
        if key == "param" {
            if self.eat("=") {
                let value = if let Some((unit, n)) = self.quantity()? {
                    if ty != unit {
                        return Err(format!("expected {ty}, got {unit}"));
                    }
                    n
                } else {
                    self.value(0)?
                };
                insert(&mut self.defaults, name, value)?;
            }
            insert(&mut self.params, name, json!(ty))
        } else if !self.movement {
            insert(&mut self.locals, name, json!(ty))
        } else {
            Err("movement uses lifecycle timers".into())
        }
    }
    fn state(&mut self, name: &str, trs: &mut Vec<Value>) -> Result<Value> {
        self.expect("{")?;
        let mut state = Object::new();
        let mut overlays = vec![];
        let mut enter = vec![];
        while !self.eat("}") {
            let key = self.take()?;
            let start = trs.len();
            match key {
                "phase" | "export_states" if self.movement => {
                    insert(&mut state, key, self.value(0)?)?;
                }
                "overlay" => {
                    let ov = self.call("type", false)?;
                    if let Some(kind) = ov.get("type").and_then(Value::as_str)
                        && matches!(kind, "scaled_stat_modifiers" | "export_siege_elapsed")
                        && ov.get("source").is_none()
                    {
                        return Err(format!(
                            "{kind} requires a named `source` variable or timer"
                        ));
                    }
                    overlays.push(ov);
                }
                "enter" => enter.push(self.action()?),
                "on" => trs.push(self.transition()?),
                "use" => {
                    let rule = self.name()?;
                    self.used.insert(rule.into());
                    let items = self
                        .rules
                        .get(rule)
                        .ok_or_else(|| format!("unknown rule {rule}"))?;
                    for item in items {
                        charge_expansion(&mut self.expanded, item)?;
                    }
                    trs.extend_from_slice(items);
                }
                _ => return Err(format!("unknown state item {key:?}")),
            }
            for tr in &mut trs[start..] {
                tr["from"] = json!(name);
                if tr["to"].is_null() {
                    tr["to"] = json!(name);
                }
            }
        }
        if !enter.is_empty() {
            state.insert("on_enter".into(), Value::Array(enter));
        }
        if !overlays.is_empty() {
            state.insert("overlays".into(), Value::Array(overlays));
        }
        Ok(Value::Object(state))
    }
    fn transition(&mut self) -> Result<Value> {
        let event = self.take()?;
        let on = if let Some((machine, event)) = event.split_once('.') {
            json!({"machine":machine,"event":event})
        } else if self.movement {
            json!(event)
        } else {
            json!(format!("on_{event}"))
        };
        let mut tr = json!({"on":on});
        if self.eat("if") {
            tr["guard"] = self.guard(0, 0)?;
        }
        self.expect("->")?;
        let target = self.name()?;
        tr["to"] = if target == "stay" {
            Value::Null
        } else {
            json!(target)
        };
        if self.eat("pass_through") {
            tr["mode"] = json!("pass_through");
        }
        if self.eat("{") {
            let mut actions = Vec::new();
            while !self.eat("}") {
                actions.push(self.action()?);
            }
            tr["actions"] = Value::Array(actions);
        }
        Ok(tr)
    }
    fn action(&mut self) -> Result<Value> {
        if self.eat("advance") {
            let var = self.name()?;
            return Ok(json!({"kind":"assign","variable":var,"value":{"next":var}}));
        }
        if !self.locals.contains_key(self.peek()) {
            return self.call("kind", false);
        }
        let var = self.name()?;
        let op = self.take()?;
        let rhs = self.expr(0, 0)?;
        let value = match op {
            "=" => rhs,
            "+=" | "-=" => json!({"op":&op[..1],"left":{"local":var},"right":rhs}),
            _ => return Err(format!("invalid assignment {op}")),
        };
        Ok(json!({"kind":"assign","variable":var,"value":value}))
    }
    fn paren_starts_comparison(&self) -> bool {
        if self.peek() != "(" {
            return false;
        }
        let mut depth = 0usize;
        for (offset, &(tok, _)) in self.tokens[self.pos..].iter().enumerate() {
            match tok {
                "(" => depth += 1,
                ")" => {
                    depth -= 1;
                    if depth == 0 {
                        return matches!(
                            self.tokens.get(self.pos + offset + 1).map(|t| t.0),
                            Some("+" | "-" | "*" | "==" | "!=" | "<" | ">" | "<=" | ">=")
                        );
                    }
                }
                _ => {}
            }
        }
        false
    }
    fn guard(&mut self, min: u8, depth: u8) -> Result<Value> {
        check_depth(depth)?;
        let mut lhs = if self.eat("!") {
            json!({"kind":"not","guard":self.guard(3,depth+1)?})
        } else if self.peek() == "(" && !self.paren_starts_comparison() {
            self.take()?;
            let g = self.guard(0, depth + 1)?;
            self.expect(")")?;
            g
        } else if self.peek().starts_with("guard.") {
            self.call("kind", true)?
        } else if self.aliases.contains_key(self.peek()) {
            let key = self.take()?;
            charge_expansion(&mut self.expanded, &self.aliases[key])?;
            self.aliases[key].clone()
        } else if self.params.get(self.peek()).is_some_and(|v| v == "boolean")
            && !matches!(
                self.tokens.get(self.pos + 1).map(|t| t.0),
                Some("==" | "!=")
            )
        {
            json!({"kind":"bool_param","value":self.value(0)?})
        } else {
            let exact = self.eat("exact");
            if exact {
                self.expect("(")?;
            }
            let left = self.expr(0, 0)?;
            if exact {
                self.expect(")")?;
            }
            let op = match self.take()? {
                "==" => "eq",
                "!=" => "ne",
                "<" => "lt",
                ">" => "gt",
                "<=" => "le",
                ">=" => "ge",
                s => return Err(format!("expected comparison, got {s}")),
            };
            json!({"kind":"compare","left":left,"op":op,"right":self.expr(0,0)?,"exact":exact})
        };
        loop {
            let (prec, kind) = match self.peek() {
                "&&" => (2, "all"),
                "||" => (1, "any"),
                _ => break,
            };
            if prec < min {
                break;
            }
            let mut guards = vec![lhs];
            let op = self.peek();
            while self.eat(op) {
                guards.push(self.guard(prec + 1, depth + 1)?);
            }
            lhs = json!({"kind":kind,"guards":guards});
        }
        Ok(lhs)
    }
    fn expr(&mut self, min: u8, depth: u8) -> Result<Value> {
        check_depth(depth)?;
        let mut left = if self.eat("(") {
            let e = self.expr(0, depth + 1)?;
            self.expect(")")?;
            e
        } else if self.eat("steps") {
            self.expect("(")?;
            let e = self.expr(0, depth + 1)?;
            self.expect(")")?;
            json!({"steps":e})
        } else if let Some(name) = self.peek().strip_suffix(".next") {
            self.take()?;
            if !self.locals.contains_key(name) {
                return Err(format!("unknown timer {name:?}"));
            }
            json!({"next":name})
        } else if self.locals.contains_key(self.peek()) {
            json!({"local":self.take()?})
        } else if self.params.contains_key(self.peek()) {
            json!({"param":self.take()?})
        } else if let Some((unit, n)) = self.quantity()? {
            json!({(unit):n})
        } else if matches!(self.peek(), "true" | "false") {
            json!(self.take()? == "true")
        } else {
            let neg = self.eat("-");
            let s = self.take()?;
            if s.as_bytes()[0].is_ascii_digit() {
                let raw = format!("{}{s}", if neg { "-" } else { "" });
                let n: i32 = raw.parse().map_err(|_| {
                    format!("expected integer or quantity with unit suffix, got {raw:?}")
                })?;
                json!(n)
            } else {
                return Err(format!("unknown or invalid expression token {s:?}"));
            }
        };
        let mut n = 0;
        loop {
            let p = match self.peek() {
                "+" | "-" => 1,
                "*" => 2,
                _ => break,
            };
            if p < min {
                break;
            }
            n += 1;
            check_depth(n)?;
            let op = self.take()?;
            let right = self.expr(p + 1, depth + 1)?;
            left = json!({"op":op,"left":left,"right":right});
        }
        Ok(left)
    }
    fn call(&mut self, tag: &str, expect_guard: bool) -> Result<Value> {
        let raw = self.take()?;
        let name = if expect_guard {
            raw.strip_prefix("guard.")
                .ok_or_else(|| format!("expected guard.<name>, found {raw:?}"))?
        } else {
            raw
        };
        if !is_valid_skill_slug(name) {
            return Err(format!("invalid name {raw:?}"));
        }
        if matches!(
            name,
            "set_counter"
                | "add_counter"
                | "set_counter_steps"
                | "set_timer"
                | "advance_timer"
                | "counter"
                | "timer"
                | "assign"
                | "compare"
        ) {
            return Err(format!("{name} requires a named variable or timer"));
        }
        self.expect("(")?;
        let mut obj = self.fields(")", 0)?;
        insert(&mut obj, tag, json!(name))?;
        Ok(Value::Object(obj))
    }
    fn fields(&mut self, end: &str, depth: u8) -> Result<Object> {
        let mut obj = Object::new();
        while !self.eat(end) {
            let k = self.name()?;
            let v = if self.eat(":") {
                self.value(depth + 1)?
            } else if self.params.contains_key(k) {
                json!({"param":k})
            } else {
                return Err(format!("expected value for {k}"));
            };
            insert(&mut obj, k, v)?;
            if !self.eat(",") {
                self.expect(end)?;
                break;
            }
        }
        Ok(obj)
    }
    fn quantity(&mut self) -> Result<Option<(&'static str, Value)>> {
        let neg = self.peek() == "-";
        let Some(&(token, _)) = self.tokens.get(self.pos + usize::from(neg)) else {
            return Ok(None);
        };
        if !token.as_bytes()[0].is_ascii_digit() {
            return Ok(None);
        }
        let unit = match token.as_bytes().last() {
            Some(b's') => "seconds",
            Some(b'm') => "meters",
            Some(b'x') => "rate",
            _ => return Ok(None),
        };
        if neg {
            self.take()?;
        }
        self.take()?;
        let raw = &token[..token.len() - 1];
        let n = serde_json::from_str(&format!("{}{raw}", if neg { "-" } else { "" }))
            .map_err(|_| format!("bad quantity {token}"))?;
        Ok(Some((unit, n)))
    }
    fn value(&mut self, depth: u8) -> Result<Value> {
        check_depth(depth)?;
        if self.eat("{") {
            return Ok(Value::Object(self.fields("}", depth)?));
        }
        if self.eat("[") {
            let mut a = Vec::new();
            while !self.eat("]") {
                a.push(self.value(depth + 1)?);
                if !self.eat(",") {
                    self.expect("]")?;
                    break;
                }
            }
            return Ok(Value::Array(a));
        }
        let neg = self.eat("-");
        let s = self.take()?;
        if s.as_bytes()[0].is_ascii_digit() {
            let num = s;
            return serde_json::from_str(&format!("{}{num}", if neg { "-" } else { "" }))
                .map_err(|_| format!("bad number {s}"));
        }
        if neg {
            return Err("expected number".into());
        }
        if s.starts_with('"') || matches!(s, "true" | "false") {
            return serde_json::from_str(s).map_err(|e| e.to_string());
        }
        if self.params.contains_key(s) {
            return Ok(json!({"param":s}));
        }
        if is_valid_skill_slug(s) {
            Ok(json!(s))
        } else {
            Err(format!("expected value, got {s:?}"))
        }
    }
}
fn check_depth(depth: u8) -> Result<()> {
    if depth > 32 {
        Err("expression nesting exceeds 32".into())
    } else {
        Ok(())
    }
}

// Aliases may reference earlier aliases. Bound the total cost of copying expansions,
// including aliases referenced more than once inside another declaration.
fn charge_expansion(total: &mut usize, v: &Value) -> Result<()> {
    *total += 1;
    if *total > 100_000 {
        return Err("rule/let expansion exceeds 100000 nodes".into());
    }
    match v {
        Value::Object(obj) => {
            for (key, child) in obj {
                *total += key.len();
                charge_expansion(total, child)?;
            }
        }
        Value::Array(a) => {
            for child in a {
                charge_expansion(total, child)?;
            }
        }
        Value::String(text) => *total += text.len(),
        _ => {}
    }
    Ok(())
}
fn check_tree(v: &Value, depth: u8) -> Result<()> {
    if depth > 64 {
        return Err("expanded template nesting exceeds 64".into());
    }
    match v {
        Value::Object(obj) => obj
            .values()
            .try_for_each(|child| check_tree(child, depth + 1)),
        Value::Array(a) => a.iter().try_for_each(|child| check_tree(child, depth + 1)),
        _ => Ok(()),
    }
}
