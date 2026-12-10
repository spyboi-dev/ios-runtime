// GuestAVFoundation: the guest AVFoundation dylib.
// AVPlayer, AVPlayerItem, AVPlayerLayer, AVAsset, and
// AVURLAsset implemented in guest code, shipping as a real
// arm64 Mach-O dylib in the guest system image at
// /System/Library/Frameworks/AVFoundation.framework, so
// covered AVFoundation selectors run as guest IMPs.
//
// State lives in the guest objects. The media clock,
// decoded frames, and audio sink stay host-side: every
// playback mutation calls the IOSGuestMediaBridge bridge
// function (op in x0, player in x1), which advances the
// host clock, feeds the WAV sink, fires periodic time
// observers, and pushes the current frame into the bound
// AVPlayerLayer's host layer contents.
//
// Containers decoded host-side: the AVFX test container
// and bare PCM16 WAV files. MP4/H.264/AAC are not decoded.
#ifndef GUEST_AVFOUNDATION_H
#define GUEST_AVFOUNDATION_H

#import "GuestQuartzCore.h"

// --- CMTime ---------------------------------------------------

typedef long long CMTimeValue;
typedef int CMTimeScale;
typedef unsigned int CMTimeFlags;
typedef long long CMTimeEpoch;

typedef struct CMTime {
    CMTimeValue value;
    CMTimeScale timescale;
    CMTimeFlags flags;
    CMTimeEpoch epoch;
} CMTime;

enum {
    kCMTimeFlags_Valid = 1 << 0,
    kCMTimeFlags_HasBeenRounded = 1 << 1,
    kCMTimeFlags_PositiveInfinity = 1 << 2,
    kCMTimeFlags_NegativeInfinity = 1 << 3,
    kCMTimeFlags_Indefinite = 1 << 4,
};

extern const CMTime kCMTimeZero;
extern const CMTime kCMTimeInvalid;
extern const CMTime kCMTimePositiveInfinity;
extern const CMTime kCMTimeNegativeInfinity;
extern const CMTime kCMTimeIndefinite;

CMTime CMTimeMake(CMTimeValue value, CMTimeScale timescale);
CMTime CMTimeMakeWithSeconds(double seconds, CMTimeScale preferredTimescale);
double CMTimeGetSeconds(CMTime time);
int CMTimeCompare(CMTime time1, CMTime time2);
CMTime CMTimeAdd(CMTime time1, CMTime time2);
CMTime CMTimeSubtract(CMTime time1, CMTime time2);

// --- NSURL declarations (host Foundation serves NSURL;
// declaration only, no guest implementation) --------------------

@interface NSURL : NSObject
+ (NSURL *)fileURLWithPath:(NSString *)path;
- (NSString *)path;
- (NSString *)absoluteString;
@end

// --- Media types and gravity -----------------------------------

typedef NSString *AVMediaType;
extern AVMediaType const AVMediaTypeVideo;
extern AVMediaType const AVMediaTypeAudio;

typedef NSString *AVLayerVideoGravity;
extern AVLayerVideoGravity const AVLayerVideoGravityResize;
extern AVLayerVideoGravity const AVLayerVideoGravityResizeAspect;
extern AVLayerVideoGravity const AVLayerVideoGravityResizeAspectFill;

typedef NSInteger AVPlayerItemStatus;
enum {
    AVPlayerItemStatusUnknown = 0,
    AVPlayerItemStatusReadyToPlay = 1,
    AVPlayerItemStatusFailed = 2,
};

// --- AVAssetTrack ----------------------------------------------

@interface AVAssetTrack : NSObject {
@public
    AVMediaType _mediaType;
}
- (AVMediaType)mediaType;
@end

// --- AVAsset ---------------------------------------------------

@interface AVAsset : NSObject {
@public
    NSString *_path;
    double _durationCache;
    BOOL _durationLoaded;
}
- (CMTime)duration;
- (NSArray *)tracks;
- (NSArray *)tracksWithMediaType:(AVMediaType)mediaType;
- (BOOL)isPlayable;
@end

// --- AVURLAsset ------------------------------------------------

@interface AVURLAsset : AVAsset {
@public
    NSURL *_url;
}
+ (AVURLAsset *)URLAssetWithURL:(NSURL *)url options:(NSDictionary *)options;
- (id)initWithURL:(NSURL *)url options:(NSDictionary *)options;
- (NSURL *)URL;
@end

// --- AVPlayerItem ----------------------------------------------

@class AVPlayer;

@interface AVPlayerItem : NSObject {
@public
    AVAsset *_asset;
    AVPlayer *_player;
}
+ (AVPlayerItem *)playerItemWithAsset:(AVAsset *)asset;
- (id)initWithAsset:(AVAsset *)asset;
- (AVAsset *)asset;
- (AVPlayerItemStatus)status;
- (CMTime)duration;
- (CMTime)currentTime;
- (NSArray *)tracks;
@end

// --- AVPlayer --------------------------------------------------

@interface AVPlayer : NSObject {
@public
    AVPlayerItem *_currentItem;
    float _volume;
    BOOL _muted;
}
+ (AVPlayer *)playerWithPlayerItem:(AVPlayerItem *)item;
- (id)initWithPlayerItem:(AVPlayerItem *)item;
- (id)init;
- (void)play;
- (void)pause;
- (void)seekToTime:(CMTime)time;
- (CMTime)currentTime;
- (float)rate;
- (void)setRate:(float)rate;
- (AVPlayerItem *)currentItem;
- (void)replaceCurrentItemWithPlayerItem:(AVPlayerItem *)item;
- (id)addPeriodicTimeObserverForInterval:(CMTime)interval
                                   queue:(id)queue
                              usingBlock:(void (^)(CMTime time))block;
- (void)removeTimeObserver:(id)observer;
- (float)volume;
- (void)setVolume:(float)volume;
- (BOOL)isMuted;
- (BOOL)muted;
- (void)setMuted:(BOOL)muted;
@end

// --- AVPlayerLayer ---------------------------------------------

@interface AVPlayerLayer : CALayer {
@public
    AVPlayer *_player;
    AVLayerVideoGravity _videoGravity;
}
+ (AVPlayerLayer *)playerLayerWithPlayer:(AVPlayer *)player;
- (id)initWithPlayer:(AVPlayer *)player;
- (AVPlayer *)player;
- (void)setPlayer:(AVPlayer *)player;
- (AVLayerVideoGravity)videoGravity;
- (void)setVideoGravity:(AVLayerVideoGravity)gravity;
- (BOOL)isReadyForDisplay;
@end

// --- AVAudioSession ----------------------------------------------

@class NSError;

typedef NSString *AVAudioSessionCategory;
typedef NSUInteger AVAudioSessionCategoryOptions;

extern AVAudioSessionCategory const AVAudioSessionCategoryPlayback;
extern AVAudioSessionCategory const AVAudioSessionCategorySoloAmbient;
extern AVAudioSessionCategory const AVAudioSessionCategoryAmbient;

@interface AVAudioSession : NSObject {
@public
    AVAudioSessionCategory _category;
    BOOL _active;
}
+ (AVAudioSession *)sharedInstance;
- (BOOL)setCategory:(AVAudioSessionCategory)category error:(NSError **)error;
- (BOOL)setCategory:(AVAudioSessionCategory)category
        withOptions:(AVAudioSessionCategoryOptions)options
              error:(NSError **)error;
- (AVAudioSessionCategory)category;
- (BOOL)setActive:(BOOL)active error:(NSError **)error;
- (float)outputVolume;
@end

#endif
