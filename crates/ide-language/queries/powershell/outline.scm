(class_statement . (simple_name) @name) @def.class
(enum_statement . (simple_name) @name) @def.enum
(enum_member (simple_name) @name) @def.enum_member
(class_property_definition (variable) @name) @def.field
(class_method_definition (simple_name) @name) @def.method
(function_statement (function_name) @name) @def.function
