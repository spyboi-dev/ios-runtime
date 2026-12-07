// Bridging header for the guest os overlay: brings the OSLog class
// and os_log_create into the Swift module os build so Logger can
// store a real OSLog with the same mangling Apple's overlay uses.
#import <os/log.h>
#import <os/signpost.h>
