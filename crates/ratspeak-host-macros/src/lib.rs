//! Host command registration.
//!
//! `#[command(contract = C)]` keeps a command function as written and
//! generates a hidden by-name dispatcher beside it. The dispatcher injects the
//! app state and decodes the other arguments as the contract entry, with its
//! camelCase keys (Tauri's convention) and field defaults. It also
//! proves at compile time that the function matches `ratspeak_api`'s entry
//! `C`, which every command must name. `registry!` turns the one command list
//! into the host's allow-list.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::{Attribute, FnArg, ItemFn, Pat, Path, ReturnType, Token, Type, parse_macro_input};

#[proc_macro_attribute]
pub fn command(attr: TokenStream, item: TokenStream) -> TokenStream {
    let CommandOptions { contract } = parse_macro_input!(attr as CommandOptions);
    let function = parse_macro_input!(item as ItemFn);
    let generated = dispatcher(&function, &contract).and_then(|dispatcher| {
        let binding = binding(&function, &contract)?;
        Ok(quote!(#dispatcher #binding))
    });
    match generated {
        Ok(generated) => quote!(#function #generated).into(),
        Err(error) => error.to_compile_error().into(),
    }
}

/// `contract = path::to::Entry`.
struct CommandOptions {
    contract: Path,
}

impl Parse for CommandOptions {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        if input.is_empty() {
            return Err(input.error(
                "every host command names its contract entry: `#[command(contract = path)]`",
            ));
        }
        let key: syn::Ident = input.parse()?;
        if key != "contract" {
            return Err(syn::Error::new(key.span(), "expected `contract = path`"));
        }
        input.parse::<Token![=]>()?;
        let contract = input.parse()?;
        input.parse::<Option<Token![,]>>()?;
        Ok(Self { contract })
    }
}

/// Proves the function matches its contract entry: the same name and the same
/// arguments by name and type (an exhaustive destructure). The dispatcher
/// encodes JSON replies as the entry's reply type, which proves the reply.
fn binding(function: &ItemFn, contract: &Path) -> syn::Result<TokenStream2> {
    let name = &function.sig.ident;
    let command = name.to_string();
    let cfgs: Vec<_> = function
        .attrs
        .iter()
        .filter(|attr| attr.path().is_ident("cfg"))
        .collect();
    let ReturnType::Type(..) = &function.sig.output else {
        return Err(syn::Error::new_spanned(
            &function.sig,
            "a contract command returns AppResult",
        ));
    };
    let binary = returns_binary(&function.sig.output);
    let entry = if binary {
        quote!(::ratspeak_api::BinaryCommand)
    } else {
        quote!(::ratspeak_api::Command)
    };
    let mut fields = Vec::new();
    let mut types = Vec::new();
    for input in &function.sig.inputs {
        let FnArg::Typed(input) = input else {
            continue;
        };
        if is_state(&input.ty) {
            continue;
        }
        if let Pat::Ident(binding) = &*input.pat {
            fields.push(binding.ident.clone());
            types.push(input.ty.clone());
        }
    }
    let arguments = format_ident!("__host_contract_arguments_{}", name);
    Ok(quote! {
        #(#cfgs)*
        const _: () = ::std::assert!(
            ::ratspeak_api::same_name(<#contract as #entry>::NAME, #command),
            ::std::concat!("`", #command, "` is bound to a contract entry with another name"),
        );
        #(#cfgs)*
        #[allow(dead_code)]
        fn #arguments(contract: #contract) {
            let #contract { #(#fields),* } = contract;
            #(let _: #types = #fields;)*
        }
    })
}

fn dispatcher(function: &ItemFn, contract: &Path) -> syn::Result<TokenStream2> {
    let name = &function.sig.ident;
    let command = name.to_string();
    let dispatcher = format_ident!("__host_command_{}", name);
    let cfgs = function
        .attrs
        .iter()
        .filter(|attr| attr.path().is_ident("cfg"));
    let mut fields = Vec::new();
    let mut call = Vec::new();
    for input in &function.sig.inputs {
        let FnArg::Typed(input) = input else {
            return Err(syn::Error::new_spanned(
                input,
                "host commands cannot take self",
            ));
        };
        if is_state(&input.ty) {
            call.push(quote!(crate::State::new(&__state)));
            continue;
        }
        let Pat::Ident(binding) = &*input.pat else {
            return Err(syn::Error::new_spanned(
                &input.pat,
                "host command arguments must be plain names",
            ));
        };
        let ident = &binding.ident;
        fields.push(ident.clone());
        call.push(quote!(#ident));
    }
    // The contract's own decoding, so its field defaults hold here too.
    let decode = quote! {
        let #contract { #(#fields),* } = crate::dispatch::request(&mut __args, #command)?;
    };
    let invoke = if function.sig.asyncness.is_some() {
        quote!(#name(#(#call),*).await)
    } else {
        quote!(#name(#(#call),*))
    };
    let reply = if returns_binary(&function.sig.output) {
        quote!(crate::dispatch::binary_reply)
    } else {
        quote!(crate::dispatch::json_reply::<<#contract as ::ratspeak_api::Command>::Reply, _>)
    };
    Ok(quote! {
        #(#cfgs)*
        #[doc(hidden)]
        pub fn #dispatcher(
            __state: ::std::sync::Arc<crate::state::AppState>,
            __args: ::serde_json::Map<::std::string::String, ::serde_json::Value>,
        ) -> crate::dispatch::CommandFuture {
            ::std::boxed::Box::pin(async move {
                #[allow(unused_mut)]
                let mut __args = crate::dispatch::Args::new(__args);
                #decode
                #reply(#invoke)
            })
        }
    })
}

fn is_state(ty: &Type) -> bool {
    matches!(ty, Type::Path(path)
        if path.path.segments.last().is_some_and(|segment| segment.ident == "State"))
}

fn returns_binary(output: &ReturnType) -> bool {
    let ReturnType::Type(_, ty) = output else {
        return false;
    };
    quote!(#ty).to_string().contains("Binary")
}

struct Entry {
    attrs: Vec<Attribute>,
    path: Path,
}

impl Parse for Entry {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        Ok(Self {
            attrs: input.call(Attribute::parse_outer)?,
            path: input.parse()?,
        })
    }
}

struct Registry(Punctuated<Entry, Token![,]>);

impl Parse for Registry {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        Punctuated::parse_terminated(input).map(Self)
    }
}

/// `registry! { module::command, #[cfg(..)] module::other, ... }` generates
/// `handler(name)` and `names()` over `crate::commands`.
#[proc_macro]
pub fn registry(input: TokenStream) -> TokenStream {
    let Registry(entries) = parse_macro_input!(input as Registry);
    let mut arms = Vec::new();
    let mut names = Vec::new();
    for Entry { attrs, path } in entries {
        let mut dispatcher = path.clone();
        let Some(last) = dispatcher.segments.last_mut() else {
            return syn::Error::new_spanned(path, "empty command path")
                .to_compile_error()
                .into();
        };
        let command = last.ident.to_string();
        last.ident = format_ident!("__host_command_{}", last.ident);
        arms.push(quote! {
            #(#attrs)*
            #command => ::std::option::Option::Some(
                crate::commands::#dispatcher as crate::dispatch::Handler
            ),
        });
        names.push(quote! {
            #(#attrs)*
            names.push(#command);
        });
    }
    quote! {
        /// The handler for `name`, or `None` when no client may call it.
        pub fn handler(name: &str) -> ::std::option::Option<crate::dispatch::Handler> {
            match name {
                #(#arms)*
                _ => ::std::option::Option::None,
            }
        }

        /// Every registered command name, in registry order.
        pub fn names() -> ::std::vec::Vec<&'static str> {
            let mut names = ::std::vec::Vec::new();
            #(#names)*
            names
        }
    }
    .into()
}
