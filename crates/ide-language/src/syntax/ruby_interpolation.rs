//! Whether a `#` typed in Ruby code can start an interpolation.

use crate::{LanguageId, Syntax};

impl Syntax {
    /// Whether the `#` in front of each of `carets` is in a literal that interpolates (`"…"`, `/…/`, `%W[…]`, a heredoc
    /// whose tag has no single quotes) and could start a `#{}` there.
    pub fn ruby_starts_interpolation(&self, text: &str, carets: &[usize]) -> bool {
        if carets.is_empty() || carets.iter().any(|at| !text[..*at].ends_with('#') || text[*at..].starts_with('{')) {
            return false;
        }
        // The grammar knows every kind of literal: with the braces written, an interpolation starts at each `#`.
        let mut sorted = carets.to_vec();
        sorted.sort_unstable();
        let (mut written, mut hashes, mut from) = (String::with_capacity(text.len() + 3), Vec::new(), 0);
        for at in sorted {
            written += &text[from..at];
            hashes.push(written.len() - 1);
            written += "{x}";
            from = at;
        }
        written += &text[from..];
        self.analyze(&LanguageId::new("ruby"), &written, |_, tree, _| {
            Some(hashes.iter().all(|&at| {
                let node = tree.root_node().descendant_for_byte_range(at, at + 1);
                node.into_iter()
                    .flat_map(super::rewrites::ancestors)
                    .any(|n| n.kind() == "interpolation" && n.start_byte() == at)
            }))
        })
        .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use crate::Syntax;

    fn starts(marked: &str) -> bool {
        let mut text = String::new();
        let mut carets = Vec::new();
        for (i, part) in marked.split('|').enumerate() {
            if i > 0 {
                text.push('#');
                carets.push(text.len());
            }
            text += part;
        }
        Syntax::new().ruby_starts_interpolation(&text, &carets)
    }

    #[test]
    fn every_literal_that_interpolates() {
        for code in [
            "puts \"a |\"",
            "puts \"|b\"",
            "puts `ls |`",
            "x = :\"a|\"",
            "x = y if name =~ /|/i",
            "split /,|/",
            "puts %(a (b) |c)",
            "puts %Q[a|]",
            "x = %W[a |]",
            "x = %I[a|]",
            "x = %x(ls |)",
            "x = %r{a/|}",
            "x = \"a\n  |\n\"",
            "x = <<EOS\na |\nEOS\n",
            "run <<~SQL, 1\n  a |\n  SQL\n",
            "x = <<-\"END OF\"\na |\n END OF\n",
            "run(<<~A, <<~'B')\n  |\n  A\n  b\n  B\n",
            "x = \"é😀 |\"",
            "\"a #{b \"|\"} c\"",
            "\"a #{b} |\"",
            "\"a #{h.map { |x| { a: 1 } }} |\"".replacen("|x|", "(x)", 1).as_str(),
            "x = ?\"\ny = \"|\"",
            "x = $'\ny = \"|\"",
            "x = a / b\ny = \"|\" / 2",
            "def /(other)\n  \"|\"\nend",
            "x = a % (b)\ny = \"|\"",
            "x = nums.reduce(:/)\ny = \"|\"",
            "class << self\n  \"|\"\nend",
            "# don't\ny = \"|\"",
            "x = \"a \\\" |\"",
            "\"a \\\\|\"",
            "a = \"|\"\nb = \"|\"",
        ] {
            assert!(starts(code), "{code}");
        }
    }

    #[test]
    fn a_plain_hash_elsewhere() {
        for code in [
            "|",
            "x = 1 |",
            "# it's \"a |\"",
            "x = 'a |'",
            "x = :'a|'",
            "x = %q(a |)",
            "x = %w[a |]",
            "x = %i[a |]",
            "x = %s(a |)",
            "x = <<~'EOS'\n  a |\n  EOS\n",
            "run(<<~A, <<~'B')\n  a\n  A\n  |\n  B\n",
            "=begin\n\"a |\"\n=end\n",
            "x = 1\n__END__\n\"a |\"\n",
            "\"a\"|",
            "\"a #{b |} c\"",
            "\"a #{b['|']} c\"",
            "x = nums.reduce(:/)\ny = 1 |",
            "x = a.empty? ? 'b' : 'c|'",
            "\"a \\|\"",
            "\"a |{name}\"",
            "a = \"|\"\nb = '|'",
        ] {
            assert!(!starts(code), "{code}");
        }
    }
}
