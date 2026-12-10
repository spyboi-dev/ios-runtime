// GuestAVFoundation implementation: the guest AVFoundation
// dylib. API state lives in guest objects; the media clock,
// decoded frames, and audio sink stay host-side behind the
// IOSGuestMediaBridge bridge function (index 1020, player
// ops 50-68 in crates/android-bridge/src/guest_media.rs).
#import "GuestAVFoundation.h"

// --- Host media bridge -----------------------------------------
//
// One symbol, two views: integer-result ops read x0,
// double-result ops read v0. The asm label binds the
// double view to the same host function.

long IOSGuestMediaBridge(long op, void *player, long a, long b, double d);
double IOSGuestMediaBridgeDouble(long op, void *player, long a, long b, double d)
    __asm__("_IOSGuestMediaBridge");

unsigned long strlen(const char *s);

static long ga_op(long op, id player, long a, long b, double d) {
    return IOSGuestMediaBridge(op, (void *)player, a, b, d);
}

static double ga_opd(long op, id player, long a, long b, double d) {
    return IOSGuestMediaBridgeDouble(op, (void *)player, a, b, d);
}

enum {
    GAOpCreated = 50,
    GAOpLoadAssetPath = 51,
    GAOpPlay = 52,
    GAOpPause = 53,
    GAOpSeek = 54,
    GAOpCurrentTime = 55,
    GAOpDuration = 56,
    GAOpRate = 57,
    GAOpSetRate = 58,
    GAOpSetLayer = 59,
    GAOpAddTimeObserver = 60,
    GAOpRemoveTimeObserver = 61,
    GAOpTick = 62,
    GAOpAudioPlayed = 63,
    GAOpSetVolume = 64,
    GAOpSetMuted = 65,
    GAOpFrameSize = 66,
    GAOpAssetDuration = 67,
    GAOpAssetFrameSize = 68,
    GAOpSetSessionVolume = 69,
    GAOpSessionVolume = 70,
};

// --- CMTime ----------------------------------------------------

const CMTime kCMTimeZero = {0, 1, kCMTimeFlags_Valid, 0};
const CMTime kCMTimeInvalid = {0, 0, 0, 0};
const CMTime kCMTimePositiveInfinity = {
    0, 0, kCMTimeFlags_Valid | kCMTimeFlags_PositiveInfinity, 0};
const CMTime kCMTimeNegativeInfinity = {
    0, 0, kCMTimeFlags_Valid | kCMTimeFlags_NegativeInfinity, 0};
const CMTime kCMTimeIndefinite = {
    0, 0, kCMTimeFlags_Valid | kCMTimeFlags_Indefinite, 0};

CMTime CMTimeMake(CMTimeValue value, CMTimeScale timescale) {
    CMTime time;
    time.value = value;
    time.timescale = timescale;
    time.flags = kCMTimeFlags_Valid;
    time.epoch = 0;
    return time;
}

CMTime CMTimeMakeWithSeconds(double seconds, CMTimeScale preferredTimescale) {
    CMTimeScale timescale = preferredTimescale > 0 ? preferredTimescale : 600;
    double scaled = seconds * (double)timescale;
    CMTimeValue value = (CMTimeValue)(scaled >= 0 ? scaled + 0.5 : scaled - 0.5);
    return CMTimeMake(value, timescale);
}

double CMTimeGetSeconds(CMTime time) {
    if (!(time.flags & kCMTimeFlags_Valid) || time.timescale == 0) {
        return 0;
    }
    return (double)time.value / (double)time.timescale;
}

int CMTimeCompare(CMTime time1, CMTime time2) {
    double a = CMTimeGetSeconds(time1);
    double b = CMTimeGetSeconds(time2);
    if (a < b) {
        return -1;
    }
    if (a > b) {
        return 1;
    }
    return 0;
}

CMTime CMTimeAdd(CMTime time1, CMTime time2) {
    return CMTimeMakeWithSeconds(CMTimeGetSeconds(time1) + CMTimeGetSeconds(time2),
                                 600);
}

CMTime CMTimeSubtract(CMTime time1, CMTime time2) {
    return CMTimeMakeWithSeconds(CMTimeGetSeconds(time1) - CMTimeGetSeconds(time2),
                                 600);
}

// --- Constants ---------------------------------------------------

AVMediaType const AVMediaTypeVideo = @"vide";
AVMediaType const AVMediaTypeAudio = @"soun";

AVLayerVideoGravity const AVLayerVideoGravityResize = @"resize";
AVLayerVideoGravity const AVLayerVideoGravityResizeAspect = @"resizeAspect";
AVLayerVideoGravity const AVLayerVideoGravityResizeAspectFill = @"resizeAspectFill";

AVAudioSessionCategory const AVAudioSessionCategoryPlayback = @"AVAudioSessionCategoryPlayback";
AVAudioSessionCategory const AVAudioSessionCategorySoloAmbient = @"AVAudioSessionCategorySoloAmbient";
AVAudioSessionCategory const AVAudioSessionCategoryAmbient = @"AVAudioSessionCategoryAmbient";

// --- Internal cross-class helpers --------------------------------

@interface AVAsset (GuestAVInternal)
- (NSString *)ga_path;
- (double)ga_durationSeconds;
- (void)ga_setPath:(NSString *)path;
@end

@interface AVPlayerItem (GuestAVInternal)
- (void)ga_setPlayer:(AVPlayer *)player;
- (AVPlayer *)ga_player;
@end

@interface AVAssetTrack (GuestAVInternal)
+ (AVAssetTrack *)ga_trackWithMediaType:(AVMediaType)mediaType;
@end

// --- AVAssetTrack ------------------------------------------------

@implementation AVAssetTrack

+ (AVAssetTrack *)ga_trackWithMediaType:(AVMediaType)mediaType {
    AVAssetTrack *track = [[AVAssetTrack alloc] init];
    track->_mediaType = mediaType;
    return track;
}

- (AVMediaType)mediaType {
    return _mediaType;
}

@end

// --- AVAsset -----------------------------------------------------

@implementation AVAsset

- (id)init {
    self = [super init];
    if (self) {
        _path = nil;
        _durationCache = 0;
        _durationLoaded = NO;
    }
    return self;
}

- (NSString *)ga_path {
    return _path;
}

- (void)ga_setPath:(NSString *)path {
    _path = path;
    _durationLoaded = NO;
}

- (double)ga_durationSeconds {
    if (!_durationLoaded) {
        _durationLoaded = YES;
        _durationCache = 0;
        if (_path) {
            const char *utf8 = [_path UTF8String];
            if (utf8) {
                _durationCache = ga_opd(GAOpAssetDuration, nil, (long)utf8,
                                        (long)strlen(utf8), 0);
            }
        }
    }
    return _durationCache;
}

- (CMTime)duration {
    return CMTimeMakeWithSeconds([self ga_durationSeconds], 600);
}

- (NSArray *)tracks {
    NSMutableArray *tracks = [[NSMutableArray alloc] init];
    BOOL hasVideo = NO;
    if (_path) {
        const char *utf8 = [_path UTF8String];
        if (utf8) {
            hasVideo =
                ga_op(GAOpAssetFrameSize, nil, (long)utf8, (long)strlen(utf8), 0) != 0;
        }
    }
    if (hasVideo) {
        [tracks addObject:[AVAssetTrack ga_trackWithMediaType:AVMediaTypeVideo]];
    }
    [tracks addObject:[AVAssetTrack ga_trackWithMediaType:AVMediaTypeAudio]];
    return tracks;
}

- (NSArray *)tracksWithMediaType:(AVMediaType)mediaType {
    NSMutableArray *matches = [[NSMutableArray alloc] init];
    NSArray *all = [self tracks];
    NSUInteger count = [all count];
    for (NSUInteger i = 0; i < count; i++) {
        AVAssetTrack *track = [all objectAtIndex:i];
        if ([[track mediaType] isEqualToString:mediaType]) {
            [matches addObject:track];
        }
    }
    return matches;
}

- (BOOL)isPlayable {
    return [self ga_durationSeconds] > 0;
}

@end

// --- AVURLAsset --------------------------------------------------

@implementation AVURLAsset

+ (AVURLAsset *)URLAssetWithURL:(NSURL *)url options:(NSDictionary *)options {
    return [[AVURLAsset alloc] initWithURL:url options:options];
}

- (id)initWithURL:(NSURL *)url options:(NSDictionary *)options {
    self = [super init];
    if (!self) {
        return nil;
    }
    _url = url;
    NSString *path = url ? [url path] : nil;
    if (!path || [path length] == 0) {
        NSString *absolute = url ? [url absoluteString] : nil;
        if (absolute && [absolute hasPrefix:@"file://"]) {
            path = [absolute substringFromIndex:7];
            if ([path hasPrefix:@"localhost/"]) {
                path = [path substringFromIndex:9];
            }
        } else {
            path = absolute;
        }
    }
    [self ga_setPath:path];
    return self;
}

- (NSURL *)URL {
    return _url;
}

@end

// --- AVPlayerItem ------------------------------------------------

@implementation AVPlayerItem

+ (AVPlayerItem *)playerItemWithAsset:(AVAsset *)asset {
    return [[AVPlayerItem alloc] initWithAsset:asset];
}

- (id)initWithAsset:(AVAsset *)asset {
    self = [super init];
    if (self) {
        _asset = asset;
        _player = nil;
    }
    return self;
}

- (AVAsset *)asset {
    return _asset;
}

- (void)ga_setPlayer:(AVPlayer *)player {
    _player = player;
}

- (AVPlayer *)ga_player {
    return _player;
}

- (AVPlayerItemStatus)status {
    if (_player) {
        return ga_opd(GAOpDuration, _player, 0, 0, 0) > 0
                   ? AVPlayerItemStatusReadyToPlay
                   : AVPlayerItemStatusUnknown;
    }
    return [_asset ga_durationSeconds] > 0 ? AVPlayerItemStatusReadyToPlay
                                           : AVPlayerItemStatusUnknown;
}

- (CMTime)duration {
    if (_player) {
        return CMTimeMakeWithSeconds(ga_opd(GAOpDuration, _player, 0, 0, 0), 600);
    }
    return [_asset duration];
}

- (CMTime)currentTime {
    if (_player) {
        return CMTimeMakeWithSeconds(ga_opd(GAOpCurrentTime, _player, 0, 0, 0), 600);
    }
    return kCMTimeZero;
}

- (NSArray *)tracks {
    return [_asset tracks];
}

@end

// --- AVPlayer ----------------------------------------------------

@implementation AVPlayer

+ (AVPlayer *)playerWithPlayerItem:(AVPlayerItem *)item {
    return [[AVPlayer alloc] initWithPlayerItem:item];
}

- (id)init {
    self = [super init];
    if (self) {
        _currentItem = nil;
        _volume = 1;
        _muted = NO;
        ga_op(GAOpCreated, self, 0, 0, 0);
    }
    return self;
}

- (id)initWithPlayerItem:(AVPlayerItem *)item {
    self = [self init];
    if (self) {
        [self replaceCurrentItemWithPlayerItem:item];
    }
    return self;
}

- (AVPlayerItem *)currentItem {
    return _currentItem;
}

- (void)replaceCurrentItemWithPlayerItem:(AVPlayerItem *)item {
    if (_currentItem && _currentItem != item) {
        [_currentItem ga_setPlayer:nil];
    }
    _currentItem = item;
    if (item) {
        [item ga_setPlayer:self];
        NSString *path = [[item asset] ga_path];
        if (path) {
            const char *utf8 = [path UTF8String];
            if (utf8) {
                ga_op(GAOpLoadAssetPath, self, (long)utf8, (long)strlen(utf8), 0);
            }
        }
    }
}

- (void)play {
    ga_op(GAOpPlay, self, 0, 0, 0);
}

- (void)pause {
    ga_op(GAOpPause, self, 0, 0, 0);
}

- (void)seekToTime:(CMTime)time {
    ga_op(GAOpSeek, self, 0, 0, CMTimeGetSeconds(time));
}

- (CMTime)currentTime {
    return CMTimeMakeWithSeconds(ga_opd(GAOpCurrentTime, self, 0, 0, 0), 600);
}

- (float)rate {
    return (float)ga_opd(GAOpRate, self, 0, 0, 0);
}

- (void)setRate:(float)rate {
    ga_op(GAOpSetRate, self, 0, 0, (double)rate);
}

- (id)addPeriodicTimeObserverForInterval:(CMTime)interval
                                   queue:(id)queue
                              usingBlock:(void (^)(CMTime time))block {
    long observerId =
        ga_op(GAOpAddTimeObserver, self, (long)block, 0, CMTimeGetSeconds(interval));
    return [NSNumber numberWithUnsignedLong:(unsigned long)observerId];
}

- (void)removeTimeObserver:(id)observer {
    long observerId = 0;
    if (observer && [observer respondsToSelector:@selector(unsignedLongValue)]) {
        observerId = (long)[observer unsignedLongValue];
    }
    ga_op(GAOpRemoveTimeObserver, self, observerId, 0, 0);
}

- (float)volume {
    return _volume;
}

- (void)setVolume:(float)volume {
    _volume = volume < 0 ? 0 : (volume > 1 ? 1 : volume);
    ga_op(GAOpSetVolume, self, 0, 0, (double)_volume);
}

- (BOOL)isMuted {
    return _muted;
}

- (BOOL)muted {
    return _muted;
}

- (void)setMuted:(BOOL)muted {
    _muted = muted;
    ga_op(GAOpSetMuted, self, muted ? 1 : 0, 0, 0);
}

@end

// --- AVPlayerLayer -----------------------------------------------

@implementation AVPlayerLayer

+ (AVPlayerLayer *)playerLayerWithPlayer:(AVPlayer *)player {
    return [[AVPlayerLayer alloc] initWithPlayer:player];
}

- (id)init {
    self = [super init];
    if (self) {
        _player = nil;
        _videoGravity = AVLayerVideoGravityResizeAspect;
    }
    return self;
}

- (id)initWithPlayer:(AVPlayer *)player {
    self = [self init];
    if (self) {
        [self setPlayer:player];
    }
    return self;
}

- (AVPlayer *)player {
    return _player;
}

- (void)setPlayer:(AVPlayer *)player {
    if (_player && _player != player) {
        ga_op(GAOpSetLayer, _player, 0, 0, 0);
    }
    _player = player;
    if (player) {
        ga_op(GAOpSetLayer, player, (long)self, 0, 0);
    }
}

- (AVLayerVideoGravity)videoGravity {
    return _videoGravity;
}

- (void)setVideoGravity:(AVLayerVideoGravity)gravity {
    _videoGravity = gravity;
    if ([gravity isEqualToString:AVLayerVideoGravityResize]) {
        [self setContentsGravity:kCAGravityResize];
    } else if ([gravity isEqualToString:AVLayerVideoGravityResizeAspectFill]) {
        [self setContentsGravity:kCAGravityResizeAspectFill];
    } else {
        [self setContentsGravity:kCAGravityResizeAspect];
    }
}

// The host owns this layer's contents (the current video
// frame). Guest CALayer content pushes carry a nil guest
// image and would clear the host frame, so gravity/scale
// changes re-push the frame after bridging, and manual
// contents are ignored.
- (void)ga_refreshContents {
    if (_player) {
        ga_op(GAOpSetLayer, _player, (long)self, 0, 0);
    }
}

- (void)setContentsGravity:(CALayerContentsGravity)gravity {
    [super setContentsGravity:gravity];
    [self ga_refreshContents];
}

- (void)setContentsScale:(CGFloat)scale {
    [super setContentsScale:scale];
    [self ga_refreshContents];
}

- (void)setContents:(id)contents {
    (void)contents;
}

- (BOOL)isReadyForDisplay {
    return _player != nil;
}

@end

// --- AVAudioSession ----------------------------------------------
//
// Category and activation are guest-side state. The output
// volume lives host-side in the audio channel: the launcher
// applies it as AudioTrack volume. There is no guest setter
// for outputVolume (it is read-only on iOS); the fixture
// drives it through the bridge op directly.

@implementation AVAudioSession

+ (AVAudioSession *)sharedInstance {
    static AVAudioSession *instance = nil;
    if (!instance) {
        instance = [[AVAudioSession alloc] init];
        instance->_category = AVAudioSessionCategorySoloAmbient;
    }
    return instance;
}

- (BOOL)setCategory:(AVAudioSessionCategory)category error:(NSError **)error {
    (void)error;
    _category = category;
    return YES;
}

- (BOOL)setCategory:(AVAudioSessionCategory)category
        withOptions:(AVAudioSessionCategoryOptions)options
              error:(NSError **)error {
    (void)options;
    return [self setCategory:category error:error];
}

- (AVAudioSessionCategory)category {
    return _category;
}

- (BOOL)setActive:(BOOL)active error:(NSError **)error {
    (void)error;
    _active = active;
    return YES;
}

- (float)outputVolume {
    return (float)ga_opd(GAOpSessionVolume, self, 0, 0, 0);
}

@end
