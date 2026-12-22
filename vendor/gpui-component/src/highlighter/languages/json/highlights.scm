(comment) @comment

(string) @string
(escape_sequence) @string.escape
(string (ERROR) @string.escape.invalid)

(number) @number

(pair key: (string) @property)

[
  (true)
  (false)
] @boolean

(null) @constant.builtin

; OpenIDEA: a name each, so the Color Scheme can colour them apart.
["{" "}"] @punctuation.brace
["[" "]"] @punctuation.square
":" @punctuation.colon
"," @punctuation.comma
