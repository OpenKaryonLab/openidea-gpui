(function_declaration name: (identifier) @name parameters: (parameter_list) @detail) @def.function
(struct_declaration name: (identifier) @name) @def.struct
(struct_member (variable_identifier_declaration name: (identifier) @name type: (type_declaration) @detail)) @def.field
(type_alias_declaration . "type" . (identifier) @name) @def.type
(global_variable_declaration
  (variable_declaration (variable_identifier_declaration name: (identifier) @name type: (type_declaration) @detail))) @def.variable
