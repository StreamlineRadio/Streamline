//! Whether the system lets the app record. Only macOS has to be asked: an app that it refuses the
//! microphone records silence, without an error. Windows and Linux refuse to open the device.

/// Whether the user, or whoever manages the computer, refused the app the microphone. It asks the
/// user nothing: macOS does that when the first input opens.
#[cfg(target_os = "macos")]
#[expect(unsafe_code, reason = "AVFoundation has no safe bindings here")]
pub fn is_refused() -> bool {
    use objc2::{class, msg_send};
    use objc2_foundation::NSString;

    /// `AVAuthorizationStatusRestricted` and `AVAuthorizationStatusDenied`.
    const REFUSED: [isize; 2] = [1, 2];

    #[link(name = "AVFoundation", kind = "framework")]
    unsafe extern "C" {
        static AVMediaTypeAudio: &'static NSString;
    }

    // SAFETY: AVFoundation has the constant and the class, which takes a media type here and
    // returns an NSInteger, since macOS 10.14.
    let status: isize = unsafe {
        msg_send![class!(AVCaptureDevice), authorizationStatusForMediaType: AVMediaTypeAudio]
    };
    REFUSED.contains(&status)
}

#[cfg(not(target_os = "macos"))]
pub fn is_refused() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(target_os = "macos")]
    fn macos_answers() {
        // The answer depends on the computer. Debug builds check that the call fits the class.
        is_refused();
    }

    #[test]
    #[cfg(not(target_os = "macos"))]
    fn only_macos_can_refuse_before_the_device_opens() {
        assert!(!is_refused());
    }
}
