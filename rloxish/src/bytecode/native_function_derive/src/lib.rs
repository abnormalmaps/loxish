use proc_macro::TokenStream;
use syn::parse_macro_input;

#[proc_macro_attribute]
pub fn native_loxish_function(args: TokenStream, item: TokenStream) -> TokenStream {
    let input = parse_macro_input!(item);
    todo!()
}
