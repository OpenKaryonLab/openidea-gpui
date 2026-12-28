(package_statement (package) @name) @def.package
(class_statement (package) @name) @def.class
(subroutine_declaration_statement name: (bareword) @name) @def.function
(method_declaration_statement name: (bareword) @name) @def.method
(source_file (expression_statement (assignment_expression left: (variable_declaration "our" (_) @name)) @def.variable))
