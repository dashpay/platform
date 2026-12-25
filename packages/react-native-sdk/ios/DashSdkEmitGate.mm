#import "DashSdkEmitGate.h"

#include <mutex>

@implementation DashSdkEmitGate {
  std::mutex _mutex;
  bool _ready;
  bool _closed;
}

- (void)setCallback:(NS_NOESCAPE void (^)(void))setCallback
{
  std::lock_guard<std::mutex> lock(_mutex);
  setCallback();
  _ready = true;
}

- (void)emit:(NS_NOESCAPE void (^)(void))emit
{
  std::lock_guard<std::mutex> lock(_mutex);
  if (_closed || !_ready) {
    return;
  }
  emit();
}

- (void)close
{
  std::lock_guard<std::mutex> lock(_mutex);
  _closed = true;
}

@end
