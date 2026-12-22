; WGSL highlighting (the grammar crate ships no query). Later patterns win.

(identifier) @variable
(type_declaration) @type
(struct_declaration name: (identifier) @type)
(function_declaration name: (identifier) @function.definition)
(type_constructor_or_function_call_expression (type_declaration (identifier) @function.call))
(struct_member (variable_identifier_declaration name: (identifier) @property))
(postfix_expression "." (identifier) @property)

[(int_literal) (float_literal)] @number
(bool_literal) @boolean
(attribute "@" @attribute (identifier) @attribute)

[
  "break" "case" "continue" "continuing" "default" "discard" "else" "enable" "fallthrough" "fn" "for" "if"
  "let" "loop" "override" "return" "struct" "switch" "type" "var" "while"
] @keyword
[(address_space) (access_mode)] @keyword
["#define_import_path" "#else" "#endif" "#ifdef" "#ifndef" "#import"] @keyword

[(line_comment) (block_comment)] @comment
