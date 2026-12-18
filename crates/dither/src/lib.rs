//! 1-bit error-diffusion dithering for Jardin's art, in jardin's palette.
//!
//! jardin.dev draws its pictures as 1-bit layers: each image is one colour or fully
//! transparent, and tone comes only from how many pixels are set. This crate makes Jardin's
//! pictures the same way, from code instead of by hand, so they can be changed and made again:
//!
//! - [`field::Field`]: the grey picture, how much colour goes at each pixel (0 to 1);
//! - [`dither::floyd_steinberg`]: a field to a 1-bit [`dither::Mask`];
//! - [`scene::Scene`]: pictures made of shapes, one field per colour, painted back to front;
//! - [`art`]: Jardin's pictures (the landscape along the bottom of the window, and band
//!   edges), each with a size and a seed, laid out by hand;
//! - [`pngio::encode`]: a mask as a 1-bit PNG, one opaque colour and full transparency.
//!
//! Everything is deterministic: the same seed and size give the same bytes, on any platform
//! (see [`noise`]).

pub mod art;
pub mod dither;
pub mod field;
pub mod noise;
pub mod pngio;
pub mod scene;
