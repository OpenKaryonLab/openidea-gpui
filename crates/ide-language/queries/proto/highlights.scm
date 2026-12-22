(field (identifier) @property)
(map_field (identifier) @property)
(oneof_field (identifier) @property)
(oneof (identifier) @type)
(option (identifier) @property)
(field_option (identifier) @property)
(enum_value_option (identifier) @property)
(block_lit (identifier) @property)
(enum_field (identifier) @constant)
[(message_name) (enum_name) (service_name) (message_or_enum_type)] @type
[(key_type) (type)] @type.builtin
(rpc_name) @function.method
[
  "syntax" "edition" "package" "import" "option" "message" "enum" "service" "rpc" "returns" "stream" "oneof"
  "map" "extend" "extensions" "reserved" "to" "max" "optional" "repeated" "required" "public" "weak" "group"
] @keyword
(string) @string
(reserved_identifier) @string
(escape_sequence) @string.escape
[(int_lit) (float_lit)] @number
[(true) (false)] @boolean
(comment) @comment
["(" ")" "[" "]" "{" "}" "<" ">"] @punctuation.bracket
[";" "," "." ":"] @punctuation.delimiter
["=" "-" "+"] @operator
