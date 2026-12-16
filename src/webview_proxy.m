#import <Network/Network.h>
#import <WebKit/WebKit.h>

@interface YTMWebKitFeature : NSObject
@property (readonly) NSString *key;
@end

@interface YTMWebKitStoreConfiguration : NSObject
- (instancetype)initNonPersistentConfiguration;
@property BOOL allowsServerPreconnect;
@end

@interface WKWebsiteDataStore (YTMProxy)
+ (instancetype)_storeWithConfiguration:(YTMWebKitStoreConfiguration *)configuration;
@end

@interface WKPreferences (YTMProxy)
- (BOOL)_peerConnectionEnabled;
- (void)_setPeerConnectionEnabled:(BOOL)enabled;
+ (NSArray<YTMWebKitFeature *> *)_features;
- (BOOL)_isEnabledForFeature:(YTMWebKitFeature *)feature;
- (void)_setEnabled:(BOOL)enabled forFeature:(YTMWebKitFeature *)feature;
@end

static WKContentRuleList *remoteLoadsOnly(void) {
    // Network.framework exempts loopback destinations even with failover disabled.
    static NSString *rules =
        @"["
         "{\"trigger\":{\"url-filter\":\"^https?://\"},\"action\":{\"type\":\"block\"}},"
         "{\"trigger\":{\"url-filter\":\"^wss?://\"},\"action\":{\"type\":\"block\"}},"
         "{\"trigger\":{\"url-filter\":\"^https?://[a-z0-9.-]+[.][a-z][a-z0-9-]*(:[0-9]+)?/\"},\"action\":{\"type\":\"ignore-previous-rules\"}},"
         "{\"trigger\":{\"url-filter\":\"^wss?://[a-z0-9.-]+[.][a-z][a-z0-9-]*(:[0-9]+)?/\"},\"action\":{\"type\":\"ignore-previous-rules\"}},"
         "{\"trigger\":{\"url-filter\":\"^[a-z]+://[a-z0-9.-]+[.]localhost(:[0-9]+)?/\"},\"action\":{\"type\":\"block\"}},"
         "{\"trigger\":{\"url-filter\":\"^[a-z]+://[a-z0-9.-]+[.]local(:[0-9]+)?/\"},\"action\":{\"type\":\"block\"}}"
         "]";
    __block BOOL finished = NO;
    __block WKContentRuleList *list = nil;
    [[WKContentRuleListStore defaultStore] compileContentRuleListForIdentifier:@"ytm-proxied-remote-loads"
        encodedContentRuleList:rules completionHandler:^(WKContentRuleList *compiled, NSError *error) {
            list = compiled;
            finished = YES;
        }];
    NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:15];
    while (!finished && deadline.timeIntervalSinceNow > 0)
        [NSRunLoop.currentRunLoop runMode:NSDefaultRunLoopMode beforeDate:deadline];
    return list;
}

int ytm_webview_proxy(void **configuration, const char *host, const char *port, int scheme,
                       const char *user, const char *password) {
    if (@available(macOS 14.0, *)) {
        nw_endpoint_t endpoint = nw_endpoint_create_host(host, port);
        if (!endpoint)
            return 0;
        nw_proxy_config_t proxy = scheme == 0
            ? nw_proxy_config_create_socksv5(endpoint)
            : nw_proxy_config_create_http_connect(endpoint, scheme == 2 ? nw_tls_create_options() : nil);
        if (!proxy)
            return 0;
        if (user)
            nw_proxy_config_set_username_and_password(proxy, user, password);
        nw_proxy_config_set_failover_allowed(proxy, false);
        WKWebViewConfiguration *config = [WKWebViewConfiguration new];
        // WebRTC can open direct UDP sockets outside WebKit's data-store proxy.
        WKPreferences *preferences = config.preferences;
        if (![preferences respondsToSelector:@selector(_setPeerConnectionEnabled:)] ||
            ![preferences respondsToSelector:@selector(_peerConnectionEnabled)])
            return 0;
        [preferences _setPeerConnectionEnabled:NO];
        if ([preferences _peerConnectionEnabled])
            return 0;
        Class storeClass = NSClassFromString(@"_WKWebsiteDataStoreConfiguration");
        if (![storeClass instancesRespondToSelector:@selector(initNonPersistentConfiguration)] ||
            ![storeClass instancesRespondToSelector:@selector(setAllowsServerPreconnect:)] ||
            ![WKWebsiteDataStore respondsToSelector:@selector(_storeWithConfiguration:)])
            return 0;
        YTMWebKitStoreConfiguration *storeConfig = [[storeClass alloc] initNonPersistentConfiguration];
        // A speculative socket can open before the content rules block a load.
        storeConfig.allowsServerPreconnect = NO;
        WKWebsiteDataStore *store = [WKWebsiteDataStore _storeWithConfiguration:storeConfig];
        // This selector was introduced by the WebKit fix that stops proxied DNS prefetch.
        if (![store respondsToSelector:NSSelectorFromString(@"_canPrefetchDNSForTesting:")])
            return -1;
        // These APIs have used network paths outside the data-store proxy.
        if (![WKPreferences respondsToSelector:@selector(_features)] ||
            ![preferences respondsToSelector:@selector(_setEnabled:forFeature:)] ||
            ![preferences respondsToSelector:@selector(_isEnabledForFeature:)])
            return 0;
        for (YTMWebKitFeature *feature in [WKPreferences _features]) {
            if ([feature.key isEqualToString:@"WebAuthenticationEnabled"] ||
                [feature.key isEqualToString:@"WebTransportEnabled"] ||
                [feature.key isEqualToString:@"LinkPreconnectEarlyHintsEnabled"]) {
                [preferences _setEnabled:NO forFeature:feature];
                if ([preferences _isEnabledForFeature:feature])
                    return 0;
            }
        }
        store.proxyConfigurations = @[proxy];
        config.websiteDataStore = store;
        WKContentRuleList *rules = remoteLoadsOnly();
        if (!rules)
            return 0;
        [config.userContentController addContentRuleList:rules];
        *configuration = (__bridge_retained void *)config;
        return 1;
    }
    return -1;
}
