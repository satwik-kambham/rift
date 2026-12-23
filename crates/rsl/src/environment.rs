use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use uuid::Uuid;

use crate::primitive::{FunctionDefinition, Primitive};
use crate::table::Table;

pub type NativeFunction = fn(Vec<Primitive>) -> Primitive;
type NativeFunctionMap = HashMap<String, NativeFunction>;

#[derive(Clone, Copy)]
pub enum DeclarationType {
    Definition,
    Assignment,
    Export,
}

pub struct Environment {
    values: RefCell<HashMap<String, (Primitive, DeclarationType)>>,
    functions: RefCell<HashMap<String, FunctionDefinition>>,
    native_functions: RefCell<NativeFunctionMap>,
    parent: Option<Rc<Environment>>,
}

impl Environment {
    pub fn new(parent: Option<Rc<Environment>>) -> Self {
        Self {
            values: RefCell::new(HashMap::new()),
            functions: RefCell::new(HashMap::new()),
            native_functions: RefCell::new(HashMap::new()),
            parent,
        }
    }

    fn root(&self) -> &Environment {
        match &self.parent {
            Some(parent) => parent.root(),
            None => self,
        }
    }

    /// Resolves a name through the scope chain, returning None when the name
    /// is not declared in any enclosing environment.
    pub fn lookup(&self, name: &str) -> Option<Primitive> {
        if let Some(value) = self.values.borrow().get(name) {
            return Some(value.0.clone());
        }

        if let Some(parent) = &self.parent {
            return parent.lookup(name);
        }

        None
    }

    /// Lenient read used for call resolution: a missing name yields null so
    /// the caller can fall through to native/RPC dispatch.
    pub fn get_value(&self, name: &str) -> Primitive {
        self.lookup(name).unwrap_or(Primitive::Null)
    }

    pub fn get_exported_values(&self) -> Table {
        let mut exported_values = Table::new();

        for (name, (value, declaration_type)) in self.values.borrow().iter() {
            if matches!(declaration_type, DeclarationType::Export) {
                exported_values.set_value(name.clone(), value.clone());
            }
        }

        exported_values
    }

    pub fn has_value_local(&self, name: &str) -> bool {
        self.values.borrow().contains_key(name)
    }

    pub fn has_value(&self, name: &str) -> bool {
        if self.has_value_local(name) {
            return true;
        }

        if let Some(parent) = &self.parent {
            return parent.has_value(name);
        }

        false
    }

    pub fn set_value_local(
        &self,
        name: String,
        value: Primitive,
        declaration_type: DeclarationType,
    ) {
        self.values
            .borrow_mut()
            .insert(name, (value, declaration_type));
    }

    pub fn set_value_non_local(
        &self,
        name: String,
        value: Primitive,
        declaration_type: DeclarationType,
    ) {
        if self.values.borrow().contains_key(&name) {
            self.values
                .borrow_mut()
                .insert(name, (value, declaration_type));
            return;
        }

        if let Some(parent) = &self.parent {
            parent.set_value_non_local(name, value, declaration_type);
            return;
        }

        self.values
            .borrow_mut()
            .insert(name, (value, declaration_type));
    }

    pub fn register_function(
        &self,
        name: String,
        function_definition: FunctionDefinition,
        export: bool,
    ) {
        let root = self.root();

        let function_id = Uuid::new_v4().to_string();

        root.functions
            .borrow_mut()
            .insert(function_id.clone(), function_definition);

        if export {
            self.set_value_local(
                name,
                Primitive::Function(function_id),
                DeclarationType::Export,
            );
        } else {
            self.set_value_local(
                name,
                Primitive::Function(function_id),
                DeclarationType::Definition,
            );
        }
    }

    pub fn register_native_function(&self, name: &str, native_function: NativeFunction) {
        let root = self.root();

        let function_id = Uuid::new_v4().to_string();

        root.native_functions
            .borrow_mut()
            .insert(function_id.clone(), native_function);

        root.set_value_local(
            name.to_string(),
            Primitive::Function(function_id),
            DeclarationType::Definition,
        );
    }

    pub fn register_anonymous_function(
        &self,
        function_definition: FunctionDefinition,
    ) -> Primitive {
        let root = self.root();
        let function_id = Uuid::new_v4().to_string();
        root.functions
            .borrow_mut()
            .insert(function_id.clone(), function_definition);
        Primitive::Function(function_id)
    }

    pub fn get_function(&self, function_id: &str) -> Option<FunctionDefinition> {
        if let Some(definition) = self.functions.borrow().get(function_id) {
            return Some(definition.clone());
        }

        if let Some(parent) = &self.parent {
            return parent.get_function(function_id);
        }

        None
    }

    pub fn get_native_function(&self, function_id: &str) -> Option<NativeFunction> {
        if let Some(func) = self.native_functions.borrow().get(function_id) {
            return Some(*func);
        }

        if let Some(parent) = &self.parent {
            return parent.get_native_function(function_id);
        }

        None
    }

    /// Returns the name a function id is bound to, if any. Anonymous
    /// functions have no name binding and return None.
    pub fn get_function_name(&self, function_id: &str) -> Option<String> {
        for (name, (value, _)) in self.values.borrow().iter() {
            if matches!(value, Primitive::Function(id) if id == function_id) {
                return Some(name.clone());
            }
        }

        if let Some(parent) = &self.parent {
            return parent.get_function_name(function_id);
        }

        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_definition(closure: Rc<Environment>) -> FunctionDefinition {
        FunctionDefinition {
            parameters: vec![],
            body: Rc::new(vec![]),
            closure,
        }
    }

    #[test]
    fn resolves_function_name_from_id() {
        let env = Environment::new(None);
        env.register_function(
            "myFunc".to_string(),
            empty_definition(Rc::new(Environment::new(None))),
            false,
        );

        let Primitive::Function(id) = env.get_value("myFunc") else {
            panic!("expected a function binding");
        };
        assert_eq!(env.get_function_name(&id).as_deref(), Some("myFunc"));
        assert_eq!(env.get_function_name("nonexistent"), None);
    }

    #[test]
    fn resolves_function_name_through_parent_chain() {
        let root = Rc::new(Environment::new(None));
        root.register_function(
            "rootFunc".to_string(),
            empty_definition(root.clone()),
            false,
        );
        let child = Environment::new(Some(root.clone()));

        let Primitive::Function(id) = root.get_value("rootFunc") else {
            panic!("expected a function binding");
        };
        assert_eq!(child.get_function_name(&id).as_deref(), Some("rootFunc"));
    }

    #[test]
    fn anonymous_functions_have_no_name() {
        let env = Environment::new(None);
        let Primitive::Function(id) =
            env.register_anonymous_function(empty_definition(Rc::new(Environment::new(None))))
        else {
            panic!("expected a function primitive");
        };
        assert_eq!(env.get_function_name(&id), None);
    }
}
