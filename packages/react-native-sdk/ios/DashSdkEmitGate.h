// Makes a Turbo Module's events safe to send from any thread, at any time.
//
// React Native's generated `emit<Name>:` throws when called before React
// Native has set the module's emitter callback, and must not be called once
// the module is invalidated: the callback refers to the module's C++ object,
// which React Native destroys right after invalidating the module. So a
// module that emits keeps one gate and:
//
//   - (void)setEventEmitterCallback:(EventEmitterCallbackWrapper *)wrapper
//   {
//     [_events setCallback:^{ [super setEventEmitterCallback:wrapper]; }];
//   }
//
//   [_events emit:^{ [self emitOnEvent:event]; }];   // to send one event
//
//   - (void)invalidate { [_events close]; ... }
//
// Every block runs under one lock, so once `close` has returned no emit is
// running and none starts.
#import <Foundation/Foundation.h>

NS_ASSUME_NONNULL_BEGIN

@interface DashSdkEmitGate : NSObject

/// Runs `setCallback` (the module's `[super setEventEmitterCallback:]`) under
/// the lock; emits run from then on.
- (void)setCallback:(NS_NOESCAPE void (^)(void))setCallback;

/// Runs `emit` under the lock if the callback is set and `close` has not
/// been called; drops it otherwise.
- (void)emit:(NS_NOESCAPE void (^)(void))emit;

/// Drops every later emit. Returns once an emit in progress has ended.
- (void)close;

@end

NS_ASSUME_NONNULL_END
