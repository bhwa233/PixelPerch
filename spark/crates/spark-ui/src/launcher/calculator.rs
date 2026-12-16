pub fn calculate(input: &str) -> Option<String> {
    let clean: String = input
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| match c {
            '\u{d7}' => '*',
            '\u{f7}' => '/',
            _ => c,
        })
        .collect();
    // The existing launcher rejects longer expressions before parsing nested operators.
    const INPUT_LIMIT: usize = 512;
    if clean.len() > INPUT_LIMIT
        || !clean
            .bytes()
            .all(|c| c.is_ascii_digit() || b".+-*/%^()".contains(&c))
        || !clean
            .trim_start_matches('-')
            .bytes()
            .any(|c| b"+-*/%^".contains(&c))
    {
        return None;
    }
    let mut parser = Parser(clean.as_bytes());
    let value = parser.expression()?;
    if !parser.0.is_empty() || !value.is_finite() {
        return None;
    }
    // Match the original calculator's twelve significant digits.
    let rounded: f64 = format!("{value:.11e}").parse().ok()?;
    Some(rounded.to_string())
}

struct Parser<'a>(&'a [u8]);

impl Parser<'_> {
    fn take(&mut self, options: &[u8]) -> Option<u8> {
        let (first, rest) = self.0.split_first()?;
        if options.contains(first) {
            self.0 = rest;
            Some(*first)
        } else {
            None
        }
    }

    fn expression(&mut self) -> Option<f64> {
        let mut value = self.term()?;
        while let Some(op) = self.take(b"+-") {
            let rhs = self.term()?;
            value = if op == b'+' { value + rhs } else { value - rhs };
        }
        Some(value)
    }

    fn term(&mut self) -> Option<f64> {
        let mut value = self.power()?;
        while let Some(op) = self.take(b"*/%") {
            let rhs = self.power()?;
            value = match op {
                b'*' => value * rhs,
                b'/' => value / rhs,
                _ => value % rhs,
            };
        }
        Some(value)
    }

    fn power(&mut self) -> Option<f64> {
        let base = self.unary()?;
        if self.take(b"^").is_some() {
            Some(base.powf(self.power()?))
        } else {
            Some(base)
        }
    }

    fn unary(&mut self) -> Option<f64> {
        match self.take(b"+-") {
            Some(b'-') => return self.unary().map(|value| -value),
            Some(_) => return self.unary(),
            None => {}
        }
        if self.take(b"(").is_some() {
            let value = self.expression()?;
            self.take(b")")?;
            return Some(value);
        }
        let end = self
            .0
            .iter()
            .position(|&c| !c.is_ascii_digit() && c != b'.')
            .unwrap_or(self.0.len());
        let (number, rest) = self.0.split_at(end);
        self.0 = rest;
        std::str::from_utf8(number).ok()?.parse().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::calculate;

    #[test]
    fn preserves_launchers_operator_precedence_and_invalid_input_behavior() {
        for (input, expected) in [
            ("1+2*3", Some("7")),
            ("(1+2)*3", Some("9")),
            ("2^3^2", Some("512")),
            ("5%2", Some("1")),
            ("2\u{d7}3", Some("6")),
            ("6\u{f7}2", Some("3")),
            ("-1+2", Some("1")),
            ("1/3", Some("0.333333333333")),
            ("1/0", None),
            ("process()", None),
            ("1+", None),
            ("42", None),
        ] {
            assert_eq!(calculate(input).as_deref(), expected, "{input}");
        }
    }
}
