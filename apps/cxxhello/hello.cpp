// SPDX-License-Identifier: GPL-3.0-only
// An ordinary C++20 program on SexOS: main(argc, argv), iostreams, files, threads,
// and the parts of C++ that games and their libraries lean on and that the earlier
// libc++ build left out: exceptions (thrown across files, through destructors,
// between threads, from the library itself) and RTTI. One line per failed check;
// the last line, on stderr, says how many passed.
#include <algorithm>
#include <atomic>
#include <charconv>
#include <cstdlib>
#include <chrono>
#include <condition_variable>
#include <cstdio>
#include <exception>
#include <filesystem>
#include <format>
#include <fstream>
#include <functional>
#include <future>
#include <iostream>
#include <map>
#include <mutex>
#include <optional>
#include <sstream>
#include <string>
#include <string_view>
#include <thread>
#include <typeinfo>
#include <unordered_map>
#include <variant>
#include <vector>

#include "shapes.h"

namespace {

int passed = 0, total = 0;
void check(const char* name, bool ok) {
  ++total;
  if (ok) ++passed;
  else std::cout << "FAIL " << name << std::endl;
}

// A global with a constructor: runs only if the program runs .init_array.
struct Registry {
  std::vector<std::string> names{"constructed"};
} registry;

thread_local int per_thread = 5;

template <class F>
bool throws_as(F f, auto&& matches) {
  try {
    f();
  } catch (const std::exception& e) {
    return matches(e);
  } catch (...) {
    return false;
  }
  return false;
}

}  // namespace

// posix_more.c: the C library calls ported engines make, on the shared sysroot.
extern "C" void sysroot_more_checks(void (*check)(const char*, int));

int main(int argc, char** argv) {
  std::cout << "arguments:";
  for (int i = 1; i < argc; ++i) std::cout << " [" << argv[i] << "]";
  std::cout << std::endl;

  check("static constructor", registry.names.size() == 1 && registry.names[0] == "constructed");

  // ---- exceptions ----
  {
    bool caught = false;
    try {
      throw std::runtime_error("plain");
    } catch (const std::runtime_error& e) {
      caught = std::string_view(e.what()) == "plain";
    }
    check("throw and catch", caught);
  }
  check("catch by base across files", throws_as([] { make_shape("square", -1); }, [](const std::exception& e) {
          auto* s = dynamic_cast<const ShapeError*>(&e);
          return s && s->code == 22 && std::string_view(e.what()) == "negative size for square";
        }));
  check("invalid_argument across files",
        throws_as([] { make_shape("hexagon", 1); }, [](const std::exception& e) { return typeid(e) == typeid(std::invalid_argument); }));
  {
    int destroyed = 0, depth = -1;
    try {
      deep_throw(6, destroyed);
    } catch (const ShapeError& e) {
      depth = e.code;
    }
    check("unwinding runs destructors", destroyed == 7 && depth == 0);
  }
  {
    int seen = 0;
    try {
      try {
        throw 42;
      } catch (int v) {
        seen = v;
        throw;  // rethrow
      }
    } catch (int v) {
      seen += v;
    }
    check("rethrow", seen == 84);
  }
  {
    std::exception_ptr saved;
    try {
      throw std::out_of_range("kept");
    } catch (...) {
      saved = std::current_exception();
    }
    bool ok = false;
    try {
      std::rethrow_exception(saved);
    } catch (const std::out_of_range& e) {
      ok = std::string_view(e.what()) == "kept";
    }
    check("exception_ptr", ok);
  }
  {
    std::vector<int> v{1, 2, 3};
    check("vector::at throws", throws_as([&] { (void)v.at(7); }, [](const std::exception& e) { return dynamic_cast<const std::out_of_range*>(&e) != nullptr; }));
    check("stoi throws", throws_as([] { (void)std::stoi("not a number"); }, [](const std::exception& e) { return typeid(e) == typeid(std::invalid_argument); }));
    check("bad_variant_access", throws_as([] { std::variant<int, std::string> x = 3; (void)std::get<std::string>(x); },
                                          [](const std::exception& e) { return typeid(e) == typeid(std::bad_variant_access); }));
    check("bad_optional_access", throws_as([] { std::optional<int> o; (void)o.value(); }, [](const std::exception& e) { return typeid(e) == typeid(std::bad_optional_access); }));
    check("bad_function_call", throws_as([] { std::function<void()> f; f(); }, [](const std::exception& e) { return typeid(e) == typeid(std::bad_function_call); }));
  }
  {
    // An exception set in a worker thread arrives through a future.
    std::promise<int> p;
    auto f = p.get_future();
    std::thread t([&] {
      try {
        throw ShapeError("from a thread", 7);
      } catch (...) {
        p.set_exception(std::current_exception());
      }
    });
    t.join();
    int code = -1;
    try {
      f.get();
    } catch (const ShapeError& e) {
      code = e.code;
    }
    check("exception through future", code == 7);
  }
  {
    // Four threads throw and catch at once: the unwinder's caches are shared.
    std::atomic<int> ok{0};
    std::vector<std::thread> ts;
    for (int i = 0; i < 4; ++i)
      ts.emplace_back([&, i] {
        for (int n = 0; n < 50; ++n) {
          int d = 0;
          try {
            deep_throw(i + 1, d);
          } catch (const ShapeError&) {
            if (d == i + 2) ok.fetch_add(1);
          }
        }
      });
    for (auto& t : ts) t.join();
    check("threads throwing at once", ok.load() == 200);
  }
  check("async", std::async(std::launch::async, [] { return 6 * 7; }).get() == 42);
  check("uncaught_exceptions", std::uncaught_exceptions() == 0);

  // ---- RTTI ----
  {
    std::unique_ptr<Shape> s = make_shape("circle", 2.0);
    check("virtual call", s->area() == 12.0);
    check("dynamic_cast", dynamic_cast<Circle*>(s.get()) != nullptr && dynamic_cast<Square*>(s.get()) == nullptr);
    Shape& shape = *s;
    check("typeid name", std::string_view(typeid(shape).name()) == "6Circle");
    bool bad = false;
    try {
      (void)dynamic_cast<Square&>(*s);
    } catch (const std::bad_cast&) {
      bad = true;
    }
    check("bad_cast", bad);
  }

  // ---- library ----
  {
    std::vector<int> v;
    for (int i = 0; i < 1000; ++i) v.push_back((i * 7919) % 1000);
    std::sort(v.begin(), v.end(), [](int a, int b) { return a < b; });
    check("sort", std::is_sorted(v.begin(), v.end()) && v.front() == 0 && v.back() == 999);
    std::unordered_map<std::string, int> words;
    for (const char* w : {"kiss", "lips", "kiss"}) ++words[w];
    std::map<int, std::string> ordered{{2, "b"}, {1, "a"}};
    check("maps", words["kiss"] == 2 && ordered.begin()->second == "a");
    std::ostringstream os;
    os << "pi~" << 3.25 << " n=" << 42;
    check("ostringstream", os.str() == "pi~3.25 n=42");
    char buf[32];
    auto r = std::to_chars(buf, buf + sizeof buf, 0.1);
    check("to_chars", std::string_view(buf, r.ptr - buf) == "0.1");
    check("long double parse", std::stold("2.5") == 2.5L && std::strtold("-0.125", nullptr) == -0.125L);
    check("wide parse", std::stoll(std::wstring(L"  -42")) == -42 && std::stoull(std::wstring(L"ff"), nullptr, 16) == 255);
    std::variant<int, std::string> var = std::string("x");
    check("visit", std::visit([](auto& x) { return sizeof(x) > 0; }, var));
  }
  {
    {
      std::ofstream out("cxxhello.txt");
      out << "line one\n" << 12345 << "\n";
    }
    std::ifstream in("cxxhello.txt");
    std::string first;
    int number = 0;
    std::getline(in, first);
    in >> number;
    check("fstream", first == "line one" && number == 12345);
    namespace fs = std::filesystem;
    std::error_code ec;
    fs::create_directory("cxxhello-dir", ec);
    fs::rename("cxxhello.txt", "cxxhello-dir/moved.txt", ec);
    int listed = 0;
    for (auto& entry : fs::directory_iterator("cxxhello-dir", ec)) listed += entry.path().filename() == "moved.txt";
    check("filesystem", !ec && listed == 1 && fs::file_size("cxxhello-dir/moved.txt") == 15 && fs::is_directory("cxxhello-dir"));
    fs::remove_all("cxxhello-dir", ec);
    check("filesystem remove_all", !ec && !fs::exists("cxxhello-dir"));
  }
  {
    std::mutex m;
    std::condition_variable cv;
    bool ready = false;
    long sum = 0;
    std::vector<std::thread> ts;
    for (int t = 1; t <= 4; ++t)
      ts.emplace_back([&, t] {
        per_thread += t;
        {
          std::unique_lock l(m);
          cv.wait(l, [&] { return ready; });
          sum += per_thread;
        }
      });
    {
      std::lock_guard l(m);
      ready = true;
    }
    cv.notify_all();
    for (auto& t : ts) t.join();
    check("threads, condition_variable, thread_local", sum == 4 * 5 + 10 && per_thread == 5);
  }
  {
    auto a = std::chrono::steady_clock::now();
    std::this_thread::sleep_for(std::chrono::milliseconds(20));
    auto ms = std::chrono::duration_cast<std::chrono::milliseconds>(std::chrono::steady_clock::now() - a).count();
    check("steady_clock + sleep_for", ms >= 15 && ms < 5000);
  }

  {
    // libc++ 20 (clang 20 sysroot): atomic_ref and std::format, which WebKit needs.
    int value = 40;
    std::atomic_ref<int> ref(value);
    ref.fetch_add(2);
    check("atomic_ref and format", value == 42 && std::format("{}-{:x}", value, 255) == "42-ff");
  }
  sysroot_more_checks([](const char* name, int ok) { check(name, ok != 0); });

  std::fprintf(stderr, "[cxxhello.%s] passed=%d/%d\n", passed == total ? "ok" : "fail", passed, total);
  return passed == total ? 0 : 1;
}
