
impl Given for f64 {
    fn given(v: &Json<'_>, at: &At<'_>) -> Result<Self, String> {
        match v {
            Json::Number(n) => (n.parse().ok().filter(|n: &f64| n.is_finite()))
                .ok_or_else(|| at.wrong(" is a number")),
            _ => Err(at.wrong(" is a number")),
        }
    }
}

impl Told for f64 {
    fn told(&self, out: &mut String) {
        // JSON has no word for a number that is not one.
        if self.is_finite() {
            out.push_str(&self.to_string());
        } else {
            out.push_str("null");
        }
    }
}
