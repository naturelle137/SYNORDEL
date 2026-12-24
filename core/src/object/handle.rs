//! A capability: object, rights and the lease chain it was derived through.

use alloc::boxed::Box;
use alloc::sync::Arc;
use core::mem::ManuallyDrop;
use core::sync::atomic::Ordering;

use synordel_abi::{Error, Result, Rights};

use super::channel::Message;
use super::lease::LeaseNode;
use super::{Object, Typed};

pub struct Handle {
    object: Object,
    rights: Rights,
    lease: Option<Arc<LeaseNode>>,
}

impl Handle {
    pub fn new(object: impl Into<Object>, rights: Rights, lease: Option<Arc<LeaseNode>>) -> Self {
        let object = object.into();
        object.header().handles.fetch_add(1, Ordering::Relaxed);
        Handle {
            object,
            rights,
            lease,
        }
    }

    pub fn object(&self) -> &Object {
        &self.object
    }

    pub fn rights(&self) -> Rights {
        self.rights
    }

    pub fn lease(&self) -> &Option<Arc<LeaseNode>> {
        &self.lease
    }

    pub fn is_revoked(&self) -> bool {
        self.lease.as_ref().is_some_and(|l| l.is_revoked())
    }

    /// Checks revocation and rights.
    pub fn check(&self, required: Rights) -> Result<()> {
        if self.is_revoked() {
            Err(Error::Revoked)
        } else if !self.rights.contains(required) {
            Err(Error::Denied)
        } else {
            Ok(())
        }
    }

    /// Rights of a copy: `SAME` or a subset.
    pub fn reduced(&self, wanted: Rights) -> Result<Rights> {
        if wanted == Rights::SAME {
            Ok(self.rights)
        } else if !Rights::ALL.contains(wanted) {
            Err(Error::Invalid)
        } else if !self.rights.contains(wanted) {
            Err(Error::Denied)
        } else {
            Ok(wanted)
        }
    }

    pub fn duplicate(&self, wanted: Rights) -> Result<Handle> {
        Ok(Handle::new(
            self.object.clone(),
            self.reduced(wanted)?,
            self.lease.clone(),
        ))
    }

    /// Reference for the duration of an operation.
    pub fn typed<T: Typed>(&self) -> Result<T> {
        T::from_object(self.object.clone()).ok_or(Error::WrongType)
    }

    /// Drops one reference to the object. The last one ends its use; for a
    /// channel end the messages that become garbage are returned instead of
    /// dropped, so that chains of channels queued in channels do not recurse.
    fn release(object: &Object) -> Option<Box<Message>> {
        let header = object.header();
        if header.handles.fetch_sub(1, Ordering::AcqRel) != 1 {
            return None;
        }
        header.signals.cancel();
        match object {
            Object::Channel(end) => return end.close(),
            Object::Port(port) => port.close(),
            Object::Timer(timer) => timer.cancel(),
            Object::Interrupt(interrupt) => interrupt.release(),
            _ => {}
        }
        None
    }

    fn into_object(self) -> Object {
        let this = ManuallyDrop::new(self);
        // SAFETY: `this` is never dropped and each field is taken once.
        unsafe {
            drop(core::ptr::read(&this.lease));
            core::ptr::read(&this.object)
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        let mut garbage = Self::release(&self.object);
        while let Some(mut message) = garbage {
            garbage = message.next.take();
            for handle in core::mem::take(&mut message.handles).into_iter().flatten() {
                if let Some(mut more) = Self::release(&handle.into_object()) {
                    // Put the new list in front of the remaining one.
                    let mut last = &mut more;
                    while last.next.is_some() {
                        last = last.next.as_mut().expect("just checked");
                    }
                    last.next = garbage;
                    garbage = Some(more);
                }
            }
        }
    }
}
