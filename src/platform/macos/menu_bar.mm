#import <AppKit/AppKit.h>

extern "C" char *rustdesk_menu_bar_snapshot();
extern "C" void rustdesk_menu_bar_free(char *data);
extern "C" int rustdesk_menu_bar_status();
extern "C" char *rustdesk_menu_bar_peer_statuses(const char *ids);
extern "C" bool rustdesk_menu_bar_activate(const char *target);
extern "C" char *rustdesk_menu_bar_set_favorite(const char *target, bool favorite);
extern "C" void rustdesk_menu_bar_stop_service();
extern "C" void rustdesk_menu_bar_close_windows();

static const CGFloat PanelWidth = 318;
static const CGFloat Inset = 14;
static const CGFloat RowHeight = 29;
static const CGFloat FavoriteWidth = 29;
static const CGFloat DevicesTop = 66;
static const CGFloat DevicesBottomGap = 7;
static const CGFloat NativePopoverAllowance = 14;
static const NSTimeInterval PeerStatusRefreshInterval = 20;

static CGFloat HeightForDeviceList(NSUInteger count, CGFloat screenHeight, CGFloat fixedHeight) {
    CGFloat limit = floor(screenHeight / 2) - NativePopoverAllowance;
    return MAX(0, MIN(MAX(count, (NSUInteger)1) * RowHeight, limit - fixedHeight));
}

static NSDictionary *ReadJSON(const char *string) {
    if (!string) return nil;
    NSData *data = [NSData dataWithBytes:string length:strlen(string)];
    id object = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
    return [object isKindOfClass:NSDictionary.class] ? object : nil;
}

static NSTextField *Label(NSString *text, CGFloat size, NSFontWeight weight, NSColor *color) {
    NSTextField *label = [NSTextField labelWithString:text];
    label.font = [NSFont systemFontOfSize:size weight:weight];
    label.textColor = color;
    label.lineBreakMode = NSLineBreakByTruncatingTail;
    return label;
}

static BOOL SupportsSystemSymbols() {
    // The Rust dylib link does not provide Clang's availability runtime on older Intel targets.
    return [NSImage respondsToSelector:@selector(imageWithSystemSymbolName:accessibilityDescription:)];
}

#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wunguarded-availability-new"
static NSImage *Symbol(NSString *name, CGFloat size) {
    if (SupportsSystemSymbols()) {
        NSImageSymbolConfiguration *style =
            [NSImageSymbolConfiguration configurationWithPointSize:size weight:NSFontWeightRegular];
        return [[NSImage imageWithSystemSymbolName:name accessibilityDescription:nil]
            imageWithSymbolConfiguration:style];
    }
    if ([name isEqualToString:@"star.fill"]) return [NSImage imageNamed:NSImageNameMenuOnStateTemplate];
    if ([name isEqualToString:@"chevron.right"]) return [NSImage imageNamed:NSImageNameGoRightTemplate];
    if ([name isEqualToString:@"square.on.square"]) return [NSImage imageNamed:NSImageNameMultipleDocuments];
    if ([name isEqualToString:@"macwindow"]) return [NSImage imageNamed:NSImageNameActionTemplate];
    return [NSImage imageNamed:NSImageNameComputer];
}
#pragma clang diagnostic pop

static void Place(NSView *parent, NSView *view, CGFloat x, CGFloat y, CGFloat width, CGFloat height) {
    [parent addSubview:view];
    view.frame = NSMakeRect(x, y, width, height);
}

static NSImageView *Icon(NSImage *image, NSColor *tint) {
    NSImageView *view = [NSImageView imageViewWithImage:image ?: [NSImage new]];
    view.imageScaling = NSImageScaleProportionallyDown;
    view.contentTintColor = tint;
    [view setAccessibilityElement:NO];
    return view;
}

@interface RustDeskMenuBarContent : NSView
@end

@implementation RustDeskMenuBarContent
- (BOOL)isFlipped { return YES; }
- (BOOL)acceptsFirstResponder { return YES; }
@end

@interface RustDeskMenuBarRow : NSButton
@property(nonatomic, copy) NSString *deviceID;
@property(nonatomic, copy) NSString *deviceName;
@property(nonatomic, strong) NSImageView *deviceIcon;
@property(nonatomic) BOOL favorite;
@end

@implementation RustDeskMenuBarRow
- (NSView *)hitTest:(NSPoint)point { return [super hitTest:point] ? self : nil; }
- (void)updateTrackingAreas {
    [super updateTrackingAreas];
    for (NSTrackingArea *area in self.trackingAreas.copy) {
        if (area.owner == self) [self removeTrackingArea:area];
    }
    [self addTrackingArea:[[NSTrackingArea alloc] initWithRect:NSZeroRect
        options:NSTrackingMouseEnteredAndExited | NSTrackingActiveInKeyWindow | NSTrackingInVisibleRect
        owner:self userInfo:nil]];
}
- (void)mouseEntered:(NSEvent *)event {
    self.layer.backgroundColor = [NSColor.controlAccentColor colorWithAlphaComponent:0.11].CGColor;
}
- (void)mouseExited:(NSEvent *)event { self.layer.backgroundColor = nil; }
@end

@interface RustDeskFavoriteButton : NSButton
@property(nonatomic, copy) NSString *deviceID;
@property(nonatomic) BOOL favorite;
@end

@implementation RustDeskFavoriteButton
@end

@interface RustDeskMenuBar : NSObject <NSPopoverDelegate, NSTextFieldDelegate>
@property(nonatomic, strong) NSStatusItem *item;
@property(nonatomic, strong) NSPopover *popover;
@property(nonatomic, copy) NSDictionary *labels;
@property(nonatomic, strong) NSTextField *status;
@property(nonatomic, strong) NSTextField *dot;
@property(nonatomic, strong) NSTextField *message;
@property(nonatomic, strong) NSTextField *remoteField;
@property(nonatomic, strong) NSButton *connectButton;
@property(nonatomic, strong) NSScrollView *deviceList;
@property(nonatomic, strong) RustDeskMenuBarContent *utilities;
@property(nonatomic) CGFloat screenHeight;
@property(nonatomic, strong) NSTextField *localIDLabel;
@property(nonatomic, copy) NSString *localID;
@property(nonatomic, strong) NSButton *localCopyButton;
@property(nonatomic, strong) RustDeskMenuBarRow *openButton;
@property(nonatomic, strong) NSTimer *statusTimer;
@property(nonatomic, strong) dispatch_queue_t worker;
@property(nonatomic) NSUInteger request;
@property(nonatomic, copy) NSDictionary<NSString *, NSNumber *> *peerStatuses;
@property(nonatomic) NSTimeInterval nextPeerStatusQuery;
@property(nonatomic) BOOL peerStatusInFlight;
@property(nonatomic) BOOL submitting;
@property(nonatomic) BOOL favoriteSaving;
- (instancetype)initWithIcon:(NSImage *)icon brand:(NSImage *)brand labels:(NSDictionary *)labels;
@end

@implementation RustDeskMenuBar
- (NSString *)text:(NSString *)key { return self.labels[key] ?: @""; }

- (instancetype)initWithIcon:(NSImage *)icon brand:(NSImage *)brand labels:(NSDictionary *)labels {
    self = [super init];
    if (!self) return nil;
    _labels = labels;
    _worker = dispatch_queue_create("org.rustdesk.menu-bar", DISPATCH_QUEUE_SERIAL);
    _popover = [NSPopover new];
    _popover.delegate = self;
    _popover.behavior = NSPopoverBehaviorTransient;
    _screenHeight = 1024;

    NSViewController *controller = [NSViewController new];
    RustDeskMenuBarContent *content = [[RustDeskMenuBarContent alloc]
        initWithFrame:NSMakeRect(0, 0, PanelWidth, 1)];
    controller.view = content;
    _popover.contentViewController = controller;

    CGFloat column = PanelWidth - 2 * Inset;
    NSColor *secondary = NSColor.secondaryLabelColor;
    brand.size = NSMakeSize(21, 21);
    Place(content, Icon(brand, NSColor.systemBlueColor), Inset, 12, 21, 21);
    Place(content, Label([self text:@"app"], 16, NSFontWeightBold, NSColor.labelColor),
          Inset + 29, 12, 152, 21);
    _status = Label(@"", 11, NSFontWeightMedium, secondary);
    _status.alignment = NSTextAlignmentRight;
    Place(content, _status, 220, 14, 84, 16);
    _dot = Label(@"●", 8, NSFontWeightSemibold, NSColor.systemGrayColor);
    [_dot setAccessibilityElement:NO];
    Place(content, _dot, 206, 15, 9, 15);

    BOOL canConnect = [_labels[@"canConnect"] boolValue];
    if (canConnect) {
        Place(content, Label([self text:@"devices"], 14, NSFontWeightSemibold, NSColor.labelColor),
              Inset, 44, column, 18);
        _deviceList = [[NSScrollView alloc] initWithFrame:NSZeroRect];
        _deviceList.drawsBackground = NO;
        _deviceList.autohidesScrollers = YES;
        _deviceList.scrollerStyle = NSScrollerStyleOverlay;
        _deviceList.verticalScrollElasticity = NSScrollElasticityNone;
        Place(content, _deviceList, Inset - 3, DevicesTop, column + 6, RowHeight);
    }

    _utilities = [[RustDeskMenuBarContent alloc] initWithFrame:NSZeroRect];
    CGFloat nextY = 0;
    if (canConnect) {
        [self separatorIn:_utilities at:0];
        Place(_utilities, Label([self text:@"remote"], 12, NSFontWeightSemibold, NSColor.labelColor),
              Inset, 9, column, 17);
        _remoteField = [[NSTextField alloc] initWithFrame:NSZeroRect];
        _remoteField.placeholderString = [self text:@"remotePlaceholder"];
        [_remoteField setAccessibilityLabel:[self text:@"remotePlaceholder"]];
        _remoteField.font = [NSFont systemFontOfSize:13];
        _remoteField.bezelStyle = NSTextFieldRoundedBezel;
        _remoteField.delegate = self;
        _remoteField.cell.sendsActionOnEndEditing = NO;
        _remoteField.target = self;
        _remoteField.action = @selector(connectRemote:);
        _remoteField.usesSingleLineMode = YES;
        Place(_utilities, _remoteField, Inset, 28, column - 70, 25);
        _connectButton = [self button:@"connect" action:@selector(connectRemote:)];
        _connectButton.bezelColor = NSColor.systemBlueColor;
        _connectButton.enabled = NO;
        Place(_utilities, _connectButton, Inset + column - 64, 26, 64, 29);
        nextY = 65;
    }

    if ([_labels[@"showLocal"] boolValue]) {
        Place(_utilities, Label([self text:@"local"], 11, NSFontWeightMedium, secondary),
              Inset, nextY, column - 101, 15);
        _localIDLabel = Label(@"—", 17, NSFontWeightSemibold, NSColor.labelColor);
        _localIDLabel.font = [NSFont monospacedDigitSystemFontOfSize:17 weight:NSFontWeightSemibold];
        Place(_utilities, _localIDLabel, Inset, nextY + 16, column - 101, 22);

        _localCopyButton = [self button:@"copy" action:@selector(copyLocalID:)];
        _localCopyButton.image = Symbol(@"square.on.square", 11);
        _localCopyButton.imagePosition = NSImageLeft;
        _localCopyButton.enabled = NO;
        Place(_utilities, _localCopyButton, Inset + column - 92, nextY + 6, 92, 28);
        nextY += 44;
    }

    [self separatorIn:_utilities at:nextY];
    _openButton = [self row:[self text:@"open"] symbol:@"macwindow" deviceID:nil favorite:NO];
    Place(_utilities, _openButton, Inset - 3, nextY + 4, column + 6, RowHeight);
    _message = Label(@"", 10, NSFontWeightRegular, NSColor.systemRedColor);
    Place(_utilities, _message, Inset, nextY + 33, column, 12);
    Place(content, _utilities, 0, 0, PanelWidth, nextY + 46);
    [self layoutForDeviceCount:0];
    [self arrangeKeyboardNavigation];

    _item = [NSStatusBar.systemStatusBar statusItemWithLength:NSSquareStatusItemLength];
    NSStatusBarButton *button = _item.button;
    if (!button) return nil;
    icon.size = NSMakeSize(18, 18);
    [icon setTemplate:YES];
    button.image = icon;
    button.toolTip = [self text:@"app"];
    [button setAccessibilityLabel:[self text:@"app"]];
    button.target = self;
    button.action = @selector(toggle:);
    [button sendActionOn:NSEventMaskLeftMouseUp | NSEventMaskRightMouseUp];
    return self;
}

- (NSButton *)button:(NSString *)key action:(SEL)action {
    NSButton *button = [NSButton buttonWithTitle:[self text:key] target:self action:action];
    button.bezelStyle = NSBezelStyleRounded;
    button.font = [NSFont systemFontOfSize:12 weight:NSFontWeightMedium];
    return button;
}

- (RustDeskMenuBarRow *)row:(NSString *)name symbol:(NSString *)symbol
                 deviceID:(NSString *)deviceID favorite:(BOOL)favorite {
    CGFloat width = PanelWidth - 2 * Inset + 6 - (deviceID ? FavoriteWidth : 0);
    RustDeskMenuBarRow *row = [[RustDeskMenuBarRow alloc]
        initWithFrame:NSMakeRect(0, 0, width, RowHeight)];
    row.bordered = NO;
    row.title = @"";
    row.target = self;
    row.action = deviceID ? @selector(connectDevice:) : @selector(openMainWindow:);
    row.deviceID = deviceID;
    row.deviceName = name;
    row.favorite = favorite;
    row.wantsLayer = YES;
    row.layer.cornerRadius = 7;

    NSColor *tint = NSColor.secondaryLabelColor;
    row.deviceIcon = Icon(Symbol(symbol, 14), tint);
    Place(row, row.deviceIcon, 6, 5, 19, 19);
    NSTextField *title = Label(name, 13, NSFontWeightMedium, NSColor.labelColor);
    BOOL showsArrow = deviceID == nil;
    CGFloat nameX = 35;
    CGFloat endInset = showsArrow ? 26 : 3;
    CGFloat nameWidth = width - nameX - endInset;
    title.usesSingleLineMode = YES;
    Place(row, title, nameX, 5, nameWidth, 19);
    [title setAccessibilityElement:NO];
    if (showsArrow) {
        [row setAccessibilityLabel:name];
        Place(row, Icon(Symbol(@"chevron.right", 10), tint), width - 19, 7, 13, 15);
    } else {
        [self updatePeerStatusForRow:row];
    }
    return row;
}

- (void)updatePeerStatusForRow:(RustDeskMenuBarRow *)row {
    NSNumber *online = self.peerStatuses[row.deviceID];
    NSString *status = [self text:online ? (online.boolValue ? @"peerOnline" : @"peerOffline")
                                       : @"peerStatusUnknown"];
    row.deviceIcon.contentTintColor = online.boolValue ? NSColor.systemGreenColor : NSColor.secondaryLabelColor;
    row.toolTip = [NSString stringWithFormat:@"%@\n%@", row.deviceName, status];
    NSString *label = [NSString stringWithFormat:@"%@, %@", row.deviceName, status];
    if (row.favorite) label = [label stringByAppendingFormat:@", %@", [self text:@"favorite"]];
    [row setAccessibilityLabel:label];
}

- (RustDeskFavoriteButton *)favoriteButtonForDevice:(NSDictionary *)device {
    RustDeskFavoriteButton *button = [[RustDeskFavoriteButton alloc] initWithFrame:NSZeroRect];
    button.bordered = NO;
    button.deviceID = device[@"id"];
    button.favorite = [device[@"favorite"] boolValue];
    button.target = self;
    button.action = @selector(toggleFavorite:);
    NSString *action = [self text:button.favorite ? @"removeFavorite" : @"addFavorite"];
    button.toolTip = action;
    [button setAccessibilityLabel:[NSString stringWithFormat:@"%@, %@", action, device[@"name"]]];
    NSColor *tint = button.favorite ? NSColor.systemYellowColor : NSColor.secondaryLabelColor;
    if (SupportsSystemSymbols()) {
        button.title = @"";
        button.image = Symbol(button.favorite ? @"star.fill" : @"star", 13);
        button.imagePosition = NSImageOnly;
        button.contentTintColor = tint;
    } else {
        button.attributedTitle = [[NSAttributedString alloc]
            initWithString:button.favorite ? @"★" : @"☆"
            attributes:@{NSForegroundColorAttributeName: tint,
                         NSFontAttributeName: [NSFont systemFontOfSize:14]}];
    }
    return button;
}

- (void)separatorIn:(NSView *)view at:(CGFloat)y {
    NSBox *divider = [[NSBox alloc] initWithFrame:NSZeroRect];
    divider.boxType = NSBoxSeparator;
    Place(view, divider, Inset, y, PanelWidth - 2 * Inset, 1);
}

- (void)layoutForDeviceCount:(NSUInteger)count {
    NSRect utilities = self.utilities.frame;
    if (self.deviceList) {
        CGFloat fixedHeight = DevicesTop + DevicesBottomGap + NSHeight(utilities);
        CGFloat listHeight = HeightForDeviceList(count, self.screenHeight, fixedHeight);
        NSRect frame = self.deviceList.frame;
        frame.size.height = listHeight;
        self.deviceList.frame = frame;
        self.deviceList.hasVerticalScroller = count * RowHeight > listHeight + 0.5;
        utilities.origin.y = NSMaxY(frame) + DevicesBottomGap;
    } else {
        utilities.origin.y = 46;
    }
    self.utilities.frame = utilities;
    self.popover.contentSize = NSMakeSize(PanelWidth, NSMaxY(utilities));
}

- (void)showDevices:(NSArray<NSDictionary *> *)devices {
    if (!self.deviceList) return;
    [self layoutForDeviceCount:devices.count];
    CGFloat width = NSWidth(self.deviceList.frame);
    RustDeskMenuBarContent *list = [[RustDeskMenuBarContent alloc]
        initWithFrame:NSMakeRect(0, 0, width, MAX(RowHeight, devices.count * RowHeight))];
    if (devices.count == 0) {
        Place(list, Label([self text:@"empty"], 12, NSFontWeightRegular, NSColor.secondaryLabelColor),
              3, 5, width - 6, 18);
    }
    CGFloat y = 0;
    for (NSDictionary *device in devices) {
        NSString *platform = [device[@"platform"] lowercaseString];
        NSString *symbol = ([platform containsString:@"mac"]) ? @"laptopcomputer" :
            ([platform containsString:@"android"] || [platform containsString:@"ios"]) ? @"smartphone" : @"display";
        RustDeskMenuBarRow *row = [self row:device[@"name"] symbol:symbol
                                  deviceID:device[@"id"] favorite:[device[@"favorite"] boolValue]];
        Place(list, row, 0, y, width - FavoriteWidth, RowHeight);
        Place(list, [self favoriteButtonForDevice:device], width - FavoriteWidth, y, FavoriteWidth, RowHeight);
        y += RowHeight;
    }
    self.deviceList.documentView = list;
    [self.deviceList.contentView scrollToPoint:NSZeroPoint];
    [self arrangeKeyboardNavigation];
}

- (void)arrangeKeyboardNavigation {
    NSMutableArray<NSView *> *controls = [NSMutableArray array];
    for (NSView *row in self.deviceList.documentView.subviews) {
        if ([row isKindOfClass:NSButton.class]) [controls addObject:row];
    }
    if (self.remoteField) [controls addObjectsFromArray:@[self.remoteField, self.connectButton]];
    if (self.localCopyButton) [controls addObject:self.localCopyButton];
    [controls addObject:self.openButton];
    for (NSUInteger i = 0; i < controls.count; i++) {
        controls[i].nextKeyView = controls[(i + 1) % controls.count];
    }
    self.popover.contentViewController.view.nextKeyView = controls.firstObject;
}

- (void)updateStatus {
    int status = rustdesk_menu_bar_status();
    self.status.stringValue = [self text:status > 0 ? @"ready" : status == 0 ? @"connecting" : @"offline"];
    self.dot.textColor = status > 0 ? NSColor.systemGreenColor : NSColor.systemGrayColor;
    NSSize textSize = [self.status.stringValue sizeWithAttributes:@{NSFontAttributeName: self.status.font}];
    CGFloat statusWidth = MIN(ceil(textSize.width) + 8, 117);
    self.status.frame = NSMakeRect(PanelWidth - Inset - statusWidth, 14, statusWidth, 16);
    self.dot.frame = NSMakeRect(NSMinX(self.status.frame) - 11, 15, 9, 15);
}

- (void)toggle:(NSStatusBarButton *)sender {
    if (self.popover.shown) {
        [self.popover close];
        return;
    }
    if (NSApp.currentEvent.type == NSEventTypeRightMouseUp) {
        NSMenu *menu = [[NSMenu alloc] initWithTitle:[self text:@"app"]];
        [self addMenuItem:@"open" action:@selector(openMainWindow:) toMenu:menu];
        if ([self.labels[@"canStop"] boolValue]) {
            [self addMenuItem:@"stop" action:@selector(stopService:) toMenu:menu];
        }
        if ([self.labels[@"canQuit"] boolValue]) {
            [self addMenuItem:@"quit" action:@selector(quit:) toMenu:menu];
        }
        [menu popUpMenuPositioningItem:nil atLocation:NSMakePoint(0, NSHeight(sender.bounds)) inView:sender];
        return;
    }

    self.localID = @"";
    self.localIDLabel.stringValue = @"—";
    self.localCopyButton.title = [self text:@"copy"];
    self.localCopyButton.enabled = NO;
    self.message.stringValue = @"";
    self.peerStatuses = nil;
    self.nextPeerStatusQuery = 0;
    self.deviceList.documentView = nil;
    NSScreen *screen = sender.window.screen ?: NSScreen.mainScreen;
    if (screen) self.screenHeight = NSHeight(screen.frame);
    [self layoutForDeviceCount:0];
    [self arrangeKeyboardNavigation];
    [self updateStatus];

    [self.popover showRelativeToRect:sender.bounds ofView:sender preferredEdge:NSRectEdgeMinY];
    sender.highlighted = YES;
    NSView *content = self.popover.contentViewController.view;
    [content.window makeFirstResponder:content];
    self.statusTimer = [NSTimer scheduledTimerWithTimeInterval:2 target:self
        selector:@selector(statusTick:) userInfo:nil repeats:YES];

    NSUInteger request = ++self.request;
    dispatch_async(self.worker, ^{
        char *data = rustdesk_menu_bar_snapshot();
        NSDictionary *snapshot = ReadJSON(data);
        rustdesk_menu_bar_free(data);
        dispatch_async(dispatch_get_main_queue(), ^{
            if (request != self.request || !self.popover.shown) return;
            if (!snapshot) {
                self.message.stringValue = [self text:@"failed"];
                return;
            }
            [self showDevices:snapshot[@"devices"]];
            [self refreshPeerStatuses];
            self.localID = snapshot[@"id"];
            self.localIDLabel.stringValue = self.localID.length ? [self formattedLocalID] : @"—";
            self.localCopyButton.enabled = self.localID.length != 0;
        });
    });
}

- (void)addMenuItem:(NSString *)key action:(SEL)action toMenu:(NSMenu *)menu {
    NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:[self text:key] action:action keyEquivalent:@""];
    item.target = self;
    [menu addItem:item];
}

- (void)popoverDidClose:(NSNotification *)notification {
    self.request++;
    [self.statusTimer invalidate];
    self.statusTimer = nil;
    self.item.button.highlighted = NO;
}

- (void)statusTick:(NSTimer *)timer {
    [self updateStatus];
    [self refreshPeerStatuses];
}

- (void)refreshPeerStatuses {
    if (!self.popover.shown || self.peerStatusInFlight ||
        NSProcessInfo.processInfo.systemUptime < self.nextPeerStatusQuery) return;

    NSMutableArray<NSString *> *ids = [NSMutableArray array];
    for (NSView *view in self.deviceList.documentView.subviews) {
        if ([view isKindOfClass:RustDeskMenuBarRow.class]) {
            [ids addObject:((RustDeskMenuBarRow *)view).deviceID];
        }
    }
    if (!ids.count) return;
    NSData *data = [NSJSONSerialization dataWithJSONObject:ids options:0 error:nil];
    NSString *json = [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding];
    if (!json) return;

    self.peerStatusInFlight = YES;
    NSUInteger request = self.request;
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^{
        char *data = rustdesk_menu_bar_peer_statuses(json.UTF8String);
        NSDictionary *statuses = ReadJSON(data);
        rustdesk_menu_bar_free(data);
        dispatch_async(dispatch_get_main_queue(), ^{
            self.peerStatusInFlight = NO;
            if (request != self.request || !self.popover.shown) return;
            self.nextPeerStatusQuery = NSProcessInfo.processInfo.systemUptime + PeerStatusRefreshInterval;
            self.peerStatuses = statuses;
            for (NSView *view in self.deviceList.documentView.subviews) {
                if ([view isKindOfClass:RustDeskMenuBarRow.class]) {
                    [self updatePeerStatusForRow:(RustDeskMenuBarRow *)view];
                }
            }
        });
    });
}

- (NSString *)formattedLocalID {
    if ([self.localID rangeOfCharacterFromSet:NSCharacterSet.decimalDigitCharacterSet.invertedSet].location
        != NSNotFound) return self.localID;
    NSMutableString *id = [NSMutableString stringWithString:self.localID];
    for (NSInteger index = (NSInteger)id.length - 3; index > 0; index -= 3) {
        [id insertString:@" " atIndex:(NSUInteger)index];
    }
    return id;
}

- (void)controlTextDidChange:(NSNotification *)notification { [self updateConnectButton]; }

- (void)updateConnectButton {
    self.connectButton.enabled = !self.submitting &&
        [self.remoteField.stringValue stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet].length;
}

- (void)copyLocalID:(id)sender {
    if (!self.localID.length) return;
    NSPasteboard *pasteboard = NSPasteboard.generalPasteboard;
    [pasteboard clearContents];
    self.localCopyButton.title = [self text:([pasteboard setString:self.localID forType:NSPasteboardTypeString]
        ? @"copied" : @"copyFailed")];
}

- (void)connectDevice:(RustDeskMenuBarRow *)sender { [self activateDevice:sender.deviceID]; }

- (void)toggleFavorite:(RustDeskFavoriteButton *)sender {
    if (self.favoriteSaving) return;
    self.favoriteSaving = YES;
    sender.enabled = NO;
    self.message.stringValue = @"";
    NSUInteger request = self.request;
    NSString *deviceID = sender.deviceID;
    BOOL favorite = !sender.favorite;
    BOOL restoreFocus = sender.window.firstResponder == sender;
    dispatch_async(self.worker, ^{
        char *data = rustdesk_menu_bar_set_favorite(deviceID.UTF8String, favorite);
        NSDictionary *snapshot = ReadJSON(data);
        rustdesk_menu_bar_free(data);
        dispatch_async(dispatch_get_main_queue(), ^{
            self.favoriteSaving = NO;
            if (request != self.request || !self.popover.shown) return;
            if (!snapshot) {
                sender.enabled = YES;
                self.message.stringValue = [self text:@"favoriteFailed"];
                return;
            }
            [self showDevices:snapshot[@"devices"]];
            for (NSView *view in self.deviceList.documentView.subviews) {
                if ([view isKindOfClass:RustDeskFavoriteButton.class]) {
                    RustDeskFavoriteButton *button = (RustDeskFavoriteButton *)view;
                    if ([button.deviceID isEqualToString:deviceID]) {
                        [button scrollRectToVisible:button.bounds];
                        if (restoreFocus) [button.window makeFirstResponder:button];
                        break;
                    }
                }
            }
        });
    });
}

- (void)connectRemote:(id)sender {
    NSString *input = self.remoteField.stringValue;
    if (![input stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet].length) return;
    [self activateDevice:input];
}

- (void)openMainWindow:(id)sender { [self activateDevice:nil]; }

- (void)activateDevice:(NSString *)deviceID {
    if (self.submitting) return;
    self.submitting = YES;
    self.connectButton.enabled = NO;
    self.message.stringValue = @"";
    NSUInteger request = self.request;
    dispatch_async(self.worker, ^{
        BOOL started = rustdesk_menu_bar_activate(deviceID.UTF8String);
        dispatch_async(dispatch_get_main_queue(), ^{
            self.submitting = NO;
            [self updateConnectButton];
            if (request != self.request) return;
            if (started) {
                if (deviceID && [deviceID isEqualToString:self.remoteField.stringValue]) {
                    self.remoteField.stringValue = @"";
                    [self updateConnectButton];
                }
                [self.popover close];
            } else if (self.popover.shown) {
                self.message.stringValue = [self text:@"failed"];
            } else {
                NSAlert *alert = [NSAlert new];
                alert.messageText = [self text:@"failed"];
                [alert runModal];
            }
        });
    });
}

- (void)stopService:(id)sender { rustdesk_menu_bar_stop_service(); }
- (void)quit:(id)sender {
    dispatch_async(self.worker, ^{
        rustdesk_menu_bar_close_windows();
        dispatch_async(dispatch_get_main_queue(), ^{ [NSApp terminate:nil]; });
    });
}

@end

static RustDeskMenuBar *menuBar;

extern "C" bool rustdesk_install_menu_bar(const unsigned char *icon, size_t iconSize,
                                          const char *labels) {
    NSImage *statusIcon = [[NSImage alloc] initWithData:[NSData dataWithBytes:icon length:iconSize]];
    NSDictionary *strings = ReadJSON(labels);
    if (!statusIcon || !strings) return false;
    NSImage *brandIcon = [statusIcon copy];
    [brandIcon setTemplate:YES];
    menuBar = [[RustDeskMenuBar alloc] initWithIcon:statusIcon brand:brandIcon labels:strings];
    return menuBar != nil;
}
