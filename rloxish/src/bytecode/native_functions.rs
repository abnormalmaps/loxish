use std::time::SystemTime;

use ghostcollector::Mutation;

use super::datatypes::Value;
use super::interpreter::{RuntimeError, VMInner};

pub type NativeFn = for<'gc> fn(
    &mut Mutation<'gc>,
    &mut VMInner<'gc>,
    Vec<Value<'gc>>,
) -> Result<Value<'gc>, RuntimeError>;

// TODO: make a proc macro for this :(
// I'd really like to be able to do this with trait magic, but rust cannot figure out the HRTB
// magic!
pub fn clock<'gc>(
    _mc: &mut Mutation<'gc>,
    vm: &mut VMInner<'gc>,
    call_args: Vec<Value<'gc>>,
) -> Result<Value<'gc>, RuntimeError> {
    fn clock_inner<'gc>() -> Value<'gc> {
        Value::Num(
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_secs_f64(),
        )
    }
    if !call_args.is_empty() {
        return Err(RuntimeError::BadArity {
            ip: vm.ip,
            call_arity: call_args.len().try_into().unwrap(),
            arity: 0,
        });
    }
    Ok(clock_inner())
}

pub fn to_string<'gc>(
    mc: &mut Mutation<'gc>,
    vm: &mut VMInner<'gc>,
    call_args: Vec<Value<'gc>>,
) -> Result<Value<'gc>, RuntimeError> {
    fn to_string_inner<'gc>(
        mc: &mut Mutation<'gc>,
        vm: &mut VMInner<'gc>,
        value: Value<'gc>,
    ) -> Result<Value<'gc>, Box<dyn std::error::Error>> {
        let mut string = Vec::new();
        value.format(&mut string, mc)?;
        let string = String::from_utf8(string)?;
        let str_ptr = vm.get_string(mc, string);
        Ok(Value::String(str_ptr))
    }
    if call_args.len() != 1 {
        return Err(RuntimeError::BadArity {
            ip: vm.ip,
            call_arity: call_args.len().try_into().unwrap(),
            arity: 0,
        });
    }
    let value = call_args[0];
    to_string_inner(mc, vm, value).map_err(|e| RuntimeError::NativeError { e })
}

pub const BUILTINS: &[(&str, NativeFn)] = &[("clock", clock), ("to_string", to_string)];
