use std::{marker::PhantomData, rc::Rc};

use windows::{
    Win32::{
        Foundation::RPC_E_CHANGED_MODE,
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT, CoCreateInstance, CoInitializeEx, CoSetProxyBlanket,
                CoUninitialize, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE,
            },
            Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE},
            Wmi::{
                IWbemContext, IWbemLocator, IWbemServices, WBEM_FLAG_CONNECT_USE_MAX_WAIT,
                WbemLocator,
            },
        },
    },
    core::{BSTR, PCWSTR},
};

pub struct Apartment {
    initialized: bool,
    _thread: PhantomData<Rc<()>>,
}

impl Apartment {
    #[allow(unsafe_code)]
    pub fn enter(model: COINIT) -> windows::core::Result<Self> {
        // The guard remains on the thread initializing COM.
        let result = unsafe { CoInitializeEx(None, model) };
        if result != RPC_E_CHANGED_MODE {
            result.ok()?;
        }
        Ok(Self {
            initialized: result.is_ok(),
            _thread: PhantomData,
        })
    }

    #[allow(unsafe_code)]
    pub fn wmi(&self, namespace: &str) -> windows::core::Result<IWbemServices> {
        let empty = BSTR::new();
        // The apartment is live and the provider uses the caller's Windows identity.
        unsafe {
            let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
            let service = locator.ConnectServer(
                &BSTR::from(namespace),
                &empty,
                &empty,
                &empty,
                WBEM_FLAG_CONNECT_USE_MAX_WAIT.0,
                &empty,
                None::<&IWbemContext>,
            )?;
            CoSetProxyBlanket(
                &service,
                RPC_C_AUTHN_WINNT,
                RPC_C_AUTHZ_NONE,
                PCWSTR::null(),
                RPC_C_AUTHN_LEVEL_CALL,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
            )?;
            Ok(service)
        }
    }
}

impl Drop for Apartment {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        if self.initialized {
            // Balance the successful CoInitializeEx on this same thread.
            unsafe { CoUninitialize() };
        }
    }
}
