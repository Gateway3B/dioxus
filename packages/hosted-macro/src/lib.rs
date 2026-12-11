//! `#[host]`: a function that runs in the native host of a hosted app (see `dioxus-hosted`).
//!
//! ```rust,ignore
//! #[host]
//! pub async fn pick_folder(title: String) -> Result<Option<String>, HostError> {
//!     Ok(rfd::AsyncFileDialog::new().set_title(title).pick_folder().await.map(|f| f.path().display().to_string()))
//! }
//! ```
//!
//! The body runs natively wherever the app is native: in the host of a hosted app (which mounts
//! it for its page), and in a native build that is not hosted. A hosted page calls the host
//! with the arguments; a page in a plain browser gets `HostError::unavailable()`. Arguments
//! and the `Ok` value cross as JSON, so they are owned, `Serialize` and `DeserializeOwned`.

use proc_macro::TokenStream;
use quote::quote;
use syn::{FnArg, ItemFn, Pat, ReturnType, parse_macro_input, spanned::Spanned};

#[proc_macro_attribute]
pub fn host(attr: TokenStream, item: TokenStream) -> TokenStream {
    if !attr.is_empty() {
        return syn::Error::new(
            proc_macro2::TokenStream::from(attr).span(),
            "#[host] takes no arguments",
        )
        .to_compile_error()
        .into();
    }
    let function = parse_macro_input!(item as ItemFn);
    match expand(function) {
        Ok(tokens) => tokens.into(),
        Err(error) => error.to_compile_error().into(),
    }
}

fn expand(function: ItemFn) -> syn::Result<proc_macro2::TokenStream> {
    let ItemFn {
        attrs,
        vis,
        sig,
        block,
    } = function;
    if sig.asyncness.is_none() {
        return Err(syn::Error::new(
            sig.fn_token.span(),
            "#[host] functions are async: a hosted page reaches them over the network",
        ));
    }
    if !sig.generics.params.is_empty() {
        return Err(syn::Error::new(
            sig.generics.span(),
            "#[host] functions cannot be generic",
        ));
    }
    if let ReturnType::Default = sig.output {
        return Err(syn::Error::new(
            sig.span(),
            "#[host] functions return Result<T, HostError>",
        ));
    }

    let mut names = Vec::new();
    let mut types = Vec::new();
    for input in &sig.inputs {
        let FnArg::Typed(arg) = input else {
            return Err(syn::Error::new(
                input.span(),
                "#[host] functions take no self",
            ));
        };
        let Pat::Ident(ident) = arg.pat.as_ref() else {
            return Err(syn::Error::new(
                arg.pat.span(),
                "#[host] arguments are plain names",
            ));
        };
        names.push(ident.ident.clone());
        types.push(arg.ty.as_ref().clone());
    }

    let name = &sig.ident;
    Ok(quote! {
        #(#attrs)*
        #vis #sig {
            ::dioxus::hosted::__host_fn_body!(
                (::core::concat!(::core::module_path!(), "::", ::core::stringify!(#name))),
                (#(#names),*),
                #block
            )
        }

        ::dioxus::hosted::__host_fn_register!(
            (::core::concat!(::core::module_path!(), "::", ::core::stringify!(#name))),
            #name,
            (#(#names: #types),*)
        );
    })
}
