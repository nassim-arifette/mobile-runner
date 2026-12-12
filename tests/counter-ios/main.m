@import UIKit;

@interface CounterApp : UIResponder <UIApplicationDelegate>
@end
@implementation CounterApp
@end

@interface CounterScene : UIResponder <UIWindowSceneDelegate>
@property(nonatomic, strong) UIWindow *window;
@end

@implementation CounterScene {
    int _count;
}

- (void)drawCount:(UIButton *)button {
    NSString *title = [NSString stringWithFormat:@"Count %d", _count];
    [button setTitle:title forState:UIControlStateNormal];
    button.accessibilityLabel = title;
    button.accessibilityIdentifier = title;
    button.backgroundColor = [UIColor colorWithRed:25 / 255.0
                                            green:(_count ? 125 : 50) / 255.0
                                             blue:110 / 255.0 alpha:1];
}

- (void)increment:(UIButton *)button {
    ++_count;
    [self drawCount:button];
}

- (void)scene:(UIScene *)scene willConnectToSession:(UISceneSession *)session
      options:(UISceneConnectionOptions *)options {
    UIButton *button = [UIButton buttonWithType:UIButtonTypeCustom];
    button.titleLabel.font = [UIFont boldSystemFontOfSize:32];
    [button setTitleColor:UIColor.whiteColor forState:UIControlStateNormal];
    [button addTarget:self action:@selector(increment:) forControlEvents:UIControlEventTouchUpInside];
    [self drawCount:button];

    UIViewController *controller = [UIViewController new];
    controller.view = button;
    self.window = [[UIWindow alloc] initWithWindowScene:(UIWindowScene *)scene];
    self.window.rootViewController = controller;
    [self.window makeKeyAndVisible];
}
@end

int main(int argc, char *argv[]) {
    @autoreleasepool {
        return UIApplicationMain(argc, argv, nil, NSStringFromClass(CounterApp.class));
    }
}
