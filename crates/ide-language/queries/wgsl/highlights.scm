; WGSL highlighting (the grammar crate ships no query). Later patterns win.

(identifier) @variable
; Not `(type_declaration) @type`: the callee of `helper(1.0)` is one too.
(variable_identifier_declaration type: (type_declaration) @type)
(function_return_type_declaration (type_declaration) @type)
(type_alias_declaration (type_declaration) @type)
(const_expression (type_declaration) @type)
(bitcast_expression (type_declaration) @type)
(type_declaration (type_declaration) @type)
((type_constructor_or_function_call_expression (type_declaration) @type)
  (#match? @type "^(array|bool|[fiu](16|32)|vec[234]|mat[234]x[234])"))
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
