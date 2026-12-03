//! `list`.

use crate::common::clean;
use apc_ups::{list_devices, Error};

pub fn run() -> Result<(), Error> {
    let devs = list_devices()?;
    if devs.is_empty() {
        return Err(Error::NoDevice);
    }
    for d in devs {
        println!("{:04x}:{:04x} {} [{}]", d.vendor_id, d.product_id, clean(&d.product.unwrap_or_default()), clean(&d.path));
    }
    Ok(())
}
