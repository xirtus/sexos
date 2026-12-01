// SPDX-License-Identifier: GPL-3.0-only
// C++ in a SexOS program, on libc++ (scripts/build_libcxx.sh): the parts of the
// standard library a ported engine such as V8 leans on. Each check writes one line;
// the program reports how many passed.
#include <algorithm>
#include <atomic>
#include <cstdio>
#include <functional>
#include <map>
#include <memory>
#include <mutex>
#include <sstream>
#include <string>
#include <thread>
#include <unordered_map>
#include <vector>

extern "C" int __cxa_atexit(void (*)(void*), void*, void*);
extern "C" void __cxa_finalize(void*);

namespace {

struct FinalizerProbe {
  int first_dso, second_dso;
  int trace = 0;
  bool registered = true;
};

template <int Digit>
void record(void* arg) {
  auto& p = *static_cast<FinalizerProbe*>(arg);
  p.trace = p.trace * 10 + Digit;
}

void reenter(void* arg) {
  auto& p = *static_cast<FinalizerProbe*>(arg);
  p.trace = p.trace * 10 + 4;
  p.registered = __cxa_atexit(record<3>, arg, &p.first_dso) == 0;
  __cxa_finalize(&p.first_dso);
  p.trace = p.trace * 10 + 5;
}

// A global with a constructor: runs only if the program runs .init_array.
struct Registry {
  std::vector<std::string> names;
  Registry() { names.push_back("constructed"); }
};
Registry registry;

thread_local int per_thread = 5;

struct Shape {
  virtual ~Shape() = default;
  virtual double area() const = 0;
};
struct Square : Shape {
  double side;
  explicit Square(double s) : side(s) {}
  double area() const override { return side * side; }
};

}  // namespace

extern "C" int cpp_demo(char* out, unsigned long size) {
  std::string report;
  int passed = 0, total = 0;
  auto check = [&](const char* name, bool ok) {
    ++total;
    if (ok) ++passed;
    report += name;
    report += ok ? " ok\n" : " FAILED\n";
  };

  check("static constructor", registry.names.size() == 1 && registry.names[0] == "constructed");

  FinalizerProbe probe{};
  bool registered = __cxa_atexit(record<1>, &probe, &probe.first_dso) == 0 &&
                    __cxa_atexit(record<2>, &probe, &probe.second_dso) == 0 &&
                    __cxa_atexit(reenter, &probe, &probe.first_dso) == 0;
  // The nested finalizer runs the newly registered 3 and older 1 before reenter returns.
  __cxa_finalize(&probe.first_dso);
  check("reentrant destructor order", registered && probe.registered && probe.trace == 4315);
  __cxa_finalize(&probe.first_dso);
  __cxa_finalize(&probe.second_dso);
  __cxa_finalize(&probe.second_dso);
  check("per-DSO finalization", probe.trace == 43152);

  std::vector<int> v;
  for (int i = 0; i < 1000; ++i) v.push_back((i * 7919) % 1000);
  std::sort(v.begin(), v.end());
  check("vector + sort", std::is_sorted(v.begin(), v.end()) && v.front() == 0 && v.back() == 999);

  std::unordered_map<std::string, int> words;
  for (const char* w : {"web", "gl", "web", "js", "web"}) ++words[w];
  check("unordered_map<string>", words["web"] == 3 && words.size() == 3);

  std::map<int, std::string> ordered{{3, "c"}, {1, "a"}, {2, "b"}};
  std::string joined;
  for (auto& [k, s] : ordered) joined += s;
  check("map", joined == "abc");

  std::unique_ptr<Shape> shape = std::make_unique<Square>(3.0);
  check("virtual call", shape->area() == 9.0);

  std::function<int(int)> twice = [](int x) { return x * 2; };
  check("std::function", twice(21) == 42);

  std::ostringstream stream;
  stream << "pi~" << 3.25 << " n=" << 42;
  check("ostringstream", stream.str() == "pi~3.25 n=42");

  char buf[32];
  std::snprintf(buf, sizeof buf, "%d-%s", 7, "x");
  check("snprintf", std::string(buf) == "7-x");

  // Threads: four std::threads add under a std::mutex; each has its own thread_local.
  std::mutex lock;
  long sum = 0;
  std::atomic<int> own_ok{0};
  std::vector<std::thread> threads;
  for (int t = 1; t <= 4; ++t) {
    threads.emplace_back([&, t] {
      per_thread += t;
      if (per_thread == 5 + t) own_ok.fetch_add(1);
      for (int i = 0; i < 1000; ++i) {
        std::lock_guard<std::mutex> held(lock);
        sum += t;
      }
    });
  }
  for (auto& th : threads) th.join();
  check("std::thread + mutex", sum == 10000);
  check("thread_local", own_ok.load() == 4 && per_thread == 5);

  std::snprintf(out, size, "%d/%d\n%s", passed, total, report.c_str());
  return passed == total ? 0 : 1;
}
