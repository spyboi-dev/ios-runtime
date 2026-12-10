// Guest player fixture: a guest app exercising the guest
// AVFoundation dylib end to end. It writes an AVFX file
// (generated media from gen_media.py) to Documents via
// fopen, plays it through AVURLAsset + AVPlayerItem +
// AVPlayer + AVPlayerLayer, and exposes Play/Pause/Seek/
// Read/NoObs buttons plus a periodic-time-observer label.
// Links AVFoundation, QuartzCore, and UIKit by install
// name; the guest system image supplies all three.
#import "GuestAVFoundation.h"
#import "media_data.h"

#ifndef NULL
#define NULL ((void *)0)
#endif

@class UIApplication;

NSString *NSStringFromClass(Class aClass);

// C file IO through the libSystem bridge.
typedef struct FILE FILE;
FILE *fopen(const char *path, const char *mode);
unsigned long fwrite(const void *ptr, unsigned long size, unsigned long count,
                     FILE *stream);
int fclose(FILE *stream);
int mkdir(const char *path, unsigned short mode);

// Test hook: sink sample count from the media bridge
// (op 63), which has no public AVPlayer API.
long IOSGuestMediaBridge(long op, void *player, long a, long b, double d);

static void write_u32(FILE *file, unsigned int value) {
    fwrite(&value, 4, 1, file);
}

static void write_media_file(const char *path) {
    mkdir("/Documents", 0755);
    FILE *file = fopen(path, "wb");
    if (!file) {
        return;
    }
    fwrite("AVFX", 1, 4, file);
    write_u32(file, 160);
    write_u32(file, 90);
    write_u32(file, 30000);
    write_u32(file, 60);
    write_u32(file, kWavLength);
    fwrite(kWavBytes, 1, kWavLength, file);
    unsigned char row[160 * 4];
    for (int frame = 0; frame < 60; frame++) {
        for (int y = 0; y < 90; y++) {
            for (int x = 0; x < 160; x++) {
                unsigned char *px = row + x * 4;
                int squareX = kSquareX[frame];
                if (x >= squareX && x < squareX + 16 && y >= 8 && y < 24) {
                    px[0] = 255;
                    px[1] = 255;
                    px[2] = 255;
                } else {
                    px[0] = kFrameBg[frame][0];
                    px[1] = kFrameBg[frame][1];
                    px[2] = kFrameBg[frame][2];
                }
                px[3] = 255;
            }
            fwrite(row, 1, sizeof(row), file);
        }
    }
    fclose(file);
}

@interface PlayerViewController : UIViewController {
@public
    AVPlayer *_player;
    UILabel *_timeLabel;
    UILabel *_readLabel;
    UILabel *_volLabel;
    id _observer;
}
@end

@implementation PlayerViewController

- (UILabel *)labelAt:(CGRect)frame text:(NSString *)text {
    UILabel *label = [[UILabel alloc] initWithFrame:frame];
    label.text = text;
    label.font = [UIFont systemFontOfSize:16];
    [self.view addSubview:label];
    return label;
}

- (UIButton *)buttonAt:(CGRect)frame title:(NSString *)title action:(SEL)action {
    UIButton *button = [UIButton buttonWithType:UIButtonTypeSystem];
    button.frame = frame;
    [button setTitle:title forState:UIControlStateNormal];
    [button addTarget:self action:action forControlEvents:UIControlEventTouchUpInside];
    [self.view addSubview:button];
    return button;
}

- (void)updateRead {
    AVPlayerItem *item = [_player currentItem];
    long audio = IOSGuestMediaBridge(63, (void *)_player, 0, 0, 0);
    _readLabel.text = [NSString
        stringWithFormat:@"R:%.2f D:%.2f S:%ld A:%ld P:%.1f",
                         CMTimeGetSeconds([_player currentTime]),
                         CMTimeGetSeconds([item duration]),
                         (long)[item status], audio,
                         (double)[_player rate]];
}

- (void)playTapped:(id)sender {
    [_player play];
}

- (void)pauseTapped:(id)sender {
    [_player pause];
}

- (void)seekTapped:(id)sender {
    [_player seekToTime:CMTimeMakeWithSeconds(1.5, 600)];
}

- (void)readTapped:(id)sender {
    [self updateRead];
}

- (void)noObsTapped:(id)sender {
    if (_observer) {
        [_player removeTimeObserver:_observer];
        _observer = nil;
    }
}

- (void)volTapped:(id)sender {
    // outputVolume is read-only in the public API; the
    // fixture drives the host session volume through the
    // bridge op so the probe can watch it land.
    IOSGuestMediaBridge(69, NULL, 0, 0, 0.5);
    _volLabel.text = [NSString
        stringWithFormat:@"V: %.1f",
                         (double)[[AVAudioSession sharedInstance] outputVolume]];
}

- (void)viewDidLoad {
    [super viewDidLoad];
    self.title = @"Player";
    self.view.backgroundColor = [UIColor whiteColor];

    UILabel *title = [self labelAt:CGRectMake(20, 55, 350, 30)
                              text:@"Guest Player"];
    title.font = [UIFont boldSystemFontOfSize:22];

    write_media_file("/Documents/movie.avfx");
    NSURL *url = [NSURL fileURLWithPath:@"/Documents/movie.avfx"];
    AVURLAsset *asset = [AVURLAsset URLAssetWithURL:url options:nil];
    AVPlayerItem *item = [AVPlayerItem playerItemWithAsset:asset];
    _player = [AVPlayer playerWithPlayerItem:item];
    _player.volume = 0.8f;
    _player.muted = NO;

    UIView *video = [[UIView alloc] initWithFrame:CGRectMake(35, 140, 320, 180)];
    video.backgroundColor = [UIColor blackColor];
    [self.view addSubview:video];
    AVPlayerLayer *layer = [AVPlayerLayer playerLayerWithPlayer:_player];
    layer.frame = CGRectMake(0, 0, 320, 180);
    layer.videoGravity = AVLayerVideoGravityResizeAspect;
    [video.layer addSublayer:layer];

    AVAudioSession *session = [AVAudioSession sharedInstance];
    [session setCategory:AVAudioSessionCategoryPlayback error:nil];
    [session setActive:YES error:nil];

    _timeLabel = [self labelAt:CGRectMake(35, 340, 320, 30) text:@"T: 0.0"];
    _readLabel = [self labelAt:CGRectMake(35, 380, 320, 30) text:@""];
    _volLabel = [self labelAt:CGRectMake(35, 550, 320, 30) text:@"V: 1.0"];
    [self updateRead];

    [self buttonAt:CGRectMake(35, 430, 70, 44) title:@"Play"
            action:@selector(playTapped:)];
    [self buttonAt:CGRectMake(110, 430, 70, 44) title:@"Pause"
            action:@selector(pauseTapped:)];
    [self buttonAt:CGRectMake(185, 430, 70, 44) title:@"Seek"
            action:@selector(seekTapped:)];
    [self buttonAt:CGRectMake(260, 430, 80, 44) title:@"Read"
            action:@selector(readTapped:)];
    [self buttonAt:CGRectMake(35, 490, 90, 44) title:@"NoObs"
            action:@selector(noObsTapped:)];
    [self buttonAt:CGRectMake(135, 490, 70, 44) title:@"Vol"
            action:@selector(volTapped:)];

    _observer = [_player
        addPeriodicTimeObserverForInterval:CMTimeMakeWithSeconds(0.25, 600)
                                     queue:nil
                                usingBlock:^(CMTime time) {
                                    _timeLabel.text = [NSString
                                        stringWithFormat:@"T: %.1f",
                                                         CMTimeGetSeconds(time)];
                                }];
}

@end

@interface PlayerAppDelegate : NSObject {
@public
    UIWindow *_window;
}
@end

@implementation PlayerAppDelegate
- (BOOL)application:(UIApplication *)application
    didFinishLaunchingWithOptions:(NSDictionary *)launchOptions {
    _window = [[UIWindow alloc]
        initWithFrame:[[UIScreen mainScreen] bounds]];
    PlayerViewController *player = [[PlayerViewController alloc] init];
    _window.rootViewController = player;
    [_window makeKeyAndVisible];
    return YES;
}
@end

int main(int argc, char *argv[]) {
    return UIApplicationMain(argc, argv, nil,
                             NSStringFromClass([PlayerAppDelegate class]));
}
