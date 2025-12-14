//! Thread-safe FIFO queue for work distribution.
//!
//! This module provides a generic thread-safe queue with support for blocking
//! dequeue operations, making it suitable for producer-consumer patterns in
//! background worker threads.

use parking_lot::{Condvar, Mutex};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Default maximum pool size for node recycling (matches C implementation).
pub const DEFAULT_MAX_POOL_SIZE: usize = 64;

/// A thread-safe FIFO queue with blocking dequeue support.
///
/// This queue is designed for work distribution patterns where producer threads
/// enqueue work items and consumer threads dequeue and process them. The
/// `dequeue_wait` method blocks until an item is available or the queue is
/// shut down.
///
/// # Example
///
/// ```
/// use tidesdb::queue::Queue;
/// use std::thread;
///
/// let queue = Queue::new();
///
/// // Producer thread
/// queue.enqueue(42);
/// queue.enqueue(100);
///
/// // Consumer thread (non-blocking)
/// assert_eq!(queue.dequeue(), Some(42));
/// assert_eq!(queue.dequeue(), Some(100));
/// assert_eq!(queue.dequeue(), None); // Empty
/// ```
pub struct Queue<T> {
    /// The underlying storage protected by a mutex.
    inner: Mutex<QueueInner<T>>,
    /// Condition variable signaled when queue becomes non-empty.
    not_empty: Condvar,
    /// Atomic size for lock-free size queries.
    size: AtomicUsize,
    /// Shutdown flag to wake waiting threads during cleanup.
    shutdown: AtomicBool,
}

/// Internal queue state protected by the mutex.
struct QueueInner<T> {
    /// The queue data stored in a VecDeque for efficient front/back operations.
    data: VecDeque<T>,
    /// Number of threads currently waiting in dequeue_wait.
    waiter_count: usize,
}

impl<T> Queue<T> {
    /// Creates a new empty queue.
    ///
    /// # Example
    ///
    /// ```
    /// use tidesdb::queue::Queue;
    ///
    /// let queue: Queue<i32> = Queue::new();
    /// assert!(queue.is_empty());
    /// ```
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(QueueInner {
                data: VecDeque::new(),
                waiter_count: 0,
            }),
            not_empty: Condvar::new(),
            size: AtomicUsize::new(0),
            shutdown: AtomicBool::new(false),
        }
    }

    /// Creates a new queue with pre-allocated capacity.
    ///
    /// # Arguments
    ///
    /// * `capacity` - Initial capacity to pre-allocate.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            inner: Mutex::new(QueueInner {
                data: VecDeque::with_capacity(capacity),
                waiter_count: 0,
            }),
            not_empty: Condvar::new(),
            size: AtomicUsize::new(0),
            shutdown: AtomicBool::new(false),
        }
    }

    /// Adds an item to the back of the queue.
    ///
    /// This operation wakes one thread waiting in `dequeue_wait`.
    ///
    /// # Arguments
    ///
    /// * `item` - The item to enqueue.
    ///
    /// # Example
    ///
    /// ```
    /// use tidesdb::queue::Queue;
    ///
    /// let queue = Queue::new();
    /// queue.enqueue(42);
    /// assert_eq!(queue.len(), 1);
    /// ```
    pub fn enqueue(&self, item: T) {
        let mut inner = self.inner.lock();
        inner.data.push_back(item);
        self.size.fetch_add(1, Ordering::Relaxed);

        // Signal one waiting thread that queue is not empty
        self.not_empty.notify_one();
    }

    /// Removes and returns the item from the front of the queue.
    ///
    /// Returns `None` if the queue is empty. This is a non-blocking operation.
    ///
    /// # Example
    ///
    /// ```
    /// use tidesdb::queue::Queue;
    ///
    /// let queue = Queue::new();
    /// queue.enqueue(42);
    /// assert_eq!(queue.dequeue(), Some(42));
    /// assert_eq!(queue.dequeue(), None);
    /// ```
    pub fn dequeue(&self) -> Option<T> {
        let mut inner = self.inner.lock();
        if let Some(item) = inner.data.pop_front() {
            self.size.fetch_sub(1, Ordering::Relaxed);
            Some(item)
        } else {
            None
        }
    }

    /// Removes and returns an item, blocking until one is available.
    ///
    /// This method blocks the calling thread until either:
    /// - An item becomes available in the queue
    /// - The queue is shut down via `shutdown()`
    ///
    /// Returns `None` if the queue is shut down and empty.
    ///
    /// # Example
    ///
    /// ```
    /// use tidesdb::queue::Queue;
    /// use std::sync::Arc;
    /// use std::thread;
    ///
    /// let queue = Arc::new(Queue::new());
    /// let queue_clone = Arc::clone(&queue);
    ///
    /// // Consumer thread
    /// let handle = thread::spawn(move || {
    ///     queue_clone.dequeue_wait() // Blocks until item available
    /// });
    ///
    /// // Producer adds an item
    /// queue.enqueue(42);
    ///
    /// assert_eq!(handle.join().unwrap(), Some(42));
    /// ```
    pub fn dequeue_wait(&self) -> Option<T> {
        let mut inner = self.inner.lock();

        // Increment waiter count before waiting
        inner.waiter_count += 1;

        // Wait until queue is not empty or shutdown
        while inner.data.is_empty() && !self.shutdown.load(Ordering::Acquire) {
            self.not_empty.wait(&mut inner);
        }

        // Decrement waiter count after waking up
        inner.waiter_count -= 1;

        // Broadcast when waiter_count reaches zero (for shutdown synchronization)
        if inner.waiter_count == 0 {
            self.not_empty.notify_all();
        }

        // If shutdown and no data, return None
        if self.shutdown.load(Ordering::Acquire) && inner.data.is_empty() {
            return None;
        }

        // Pop the item
        if let Some(item) = inner.data.pop_front() {
            self.size.fetch_sub(1, Ordering::Relaxed);
            Some(item)
        } else {
            None
        }
    }

    /// Returns a reference to the item at the front without removing it.
    ///
    /// Returns `None` if the queue is empty.
    ///
    /// # Note
    ///
    /// This method acquires the lock and returns an owned clone of the front
    /// item (if `T: Clone`) to avoid lifetime issues with the lock guard.
    /// For lock-free peek operations, use `peek_clone`.
    pub fn peek(&self) -> Option<T>
    where
        T: Clone,
    {
        let inner = self.inner.lock();
        inner.data.front().cloned()
    }

    /// Returns a clone of the item at the specified index.
    ///
    /// Index 0 is the head (oldest item), index `len()-1` is the tail (newest).
    /// Returns `None` if the index is out of bounds.
    ///
    /// # Arguments
    ///
    /// * `index` - The index to peek at.
    ///
    /// # Example
    ///
    /// ```
    /// use tidesdb::queue::Queue;
    ///
    /// let queue = Queue::new();
    /// queue.enqueue(10);
    /// queue.enqueue(20);
    /// queue.enqueue(30);
    ///
    /// assert_eq!(queue.peek_at(0), Some(10)); // oldest
    /// assert_eq!(queue.peek_at(2), Some(30)); // newest
    /// assert_eq!(queue.peek_at(3), None);     // out of bounds
    /// ```
    pub fn peek_at(&self, index: usize) -> Option<T>
    where
        T: Clone,
    {
        let inner = self.inner.lock();
        inner.data.get(index).cloned()
    }

    /// Returns the number of items in the queue.
    ///
    /// This is an atomic operation that does not require locking.
    ///
    /// # Example
    ///
    /// ```
    /// use tidesdb::queue::Queue;
    ///
    /// let queue = Queue::new();
    /// assert_eq!(queue.len(), 0);
    /// queue.enqueue(1);
    /// queue.enqueue(2);
    /// assert_eq!(queue.len(), 2);
    /// ```
    #[inline]
    pub fn len(&self) -> usize {
        self.size.load(Ordering::Relaxed)
    }

    /// Returns `true` if the queue is empty.
    ///
    /// This is an atomic operation that does not require locking.
    ///
    /// # Example
    ///
    /// ```
    /// use tidesdb::queue::Queue;
    ///
    /// let queue = Queue::new();
    /// assert!(queue.is_empty());
    /// queue.enqueue(1);
    /// assert!(!queue.is_empty());
    /// ```
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.size.load(Ordering::Relaxed) == 0
    }

    /// Removes all items from the queue without consuming them.
    ///
    /// # Example
    ///
    /// ```
    /// use tidesdb::queue::Queue;
    ///
    /// let queue = Queue::new();
    /// queue.enqueue(1);
    /// queue.enqueue(2);
    /// queue.enqueue(3);
    /// assert_eq!(queue.len(), 3);
    ///
    /// queue.clear();
    /// assert!(queue.is_empty());
    /// ```
    pub fn clear(&self) {
        let mut inner = self.inner.lock();
        inner.data.clear();
        self.size.store(0, Ordering::Relaxed);
    }

    /// Clears the queue and returns all items as a vector.
    ///
    /// This is useful for draining the queue during cleanup.
    pub fn drain(&self) -> Vec<T> {
        let mut inner = self.inner.lock();
        let items: Vec<T> = inner.data.drain(..).collect();
        self.size.store(0, Ordering::Relaxed);
        items
    }

    /// Iterates over all items in the queue and calls the provided function.
    ///
    /// Items are not removed from the queue. The function receives each item
    /// by reference.
    ///
    /// # Arguments
    ///
    /// * `f` - Function to call for each item.
    ///
    /// # Returns
    ///
    /// The number of items processed.
    ///
    /// # Example
    ///
    /// ```
    /// use tidesdb::queue::Queue;
    ///
    /// let queue = Queue::new();
    /// queue.enqueue(10);
    /// queue.enqueue(20);
    /// queue.enqueue(30);
    ///
    /// let mut sum = 0;
    /// let count = queue.foreach(|&item| sum += item);
    ///
    /// assert_eq!(count, 3);
    /// assert_eq!(sum, 60);
    /// ```
    pub fn foreach<F>(&self, mut f: F) -> usize
    where
        F: FnMut(&T),
    {
        let inner = self.inner.lock();
        let count = inner.data.len();
        for item in inner.data.iter() {
            f(item);
        }
        count
    }

    /// Iterates over all items with mutable access.
    ///
    /// # Arguments
    ///
    /// * `f` - Function to call for each item with mutable access.
    ///
    /// # Returns
    ///
    /// The number of items processed.
    pub fn foreach_mut<F>(&self, mut f: F) -> usize
    where
        F: FnMut(&mut T),
    {
        let mut inner = self.inner.lock();
        let count = inner.data.len();
        for item in inner.data.iter_mut() {
            f(item);
        }
        count
    }

    /// Signals shutdown and wakes all waiting threads.
    ///
    /// After shutdown, `dequeue_wait` will return `None` if the queue is empty.
    /// Items can still be enqueued and dequeued, but waiting threads will be
    /// woken and may return `None`.
    ///
    /// # Example
    ///
    /// ```
    /// use tidesdb::queue::Queue;
    /// use std::sync::Arc;
    /// use std::thread;
    ///
    /// let queue: Arc<Queue<i32>> = Arc::new(Queue::new());
    /// let queue_clone = Arc::clone(&queue);
    ///
    /// let handle = thread::spawn(move || {
    ///     queue_clone.dequeue_wait() // Will return None after shutdown
    /// });
    ///
    /// // Give the thread time to start waiting
    /// std::thread::sleep(std::time::Duration::from_millis(10));
    ///
    /// queue.shutdown();
    /// assert_eq!(handle.join().unwrap(), None);
    /// ```
    pub fn shutdown(&self) {
        self.shutdown.store(true, Ordering::Release);
        self.not_empty.notify_all();
    }

    /// Returns `true` if the queue has been shut down.
    #[inline]
    pub fn is_shutdown(&self) -> bool {
        self.shutdown.load(Ordering::Acquire)
    }

    /// Waits until all waiting threads have exited.
    ///
    /// This is useful during cleanup to ensure no threads are blocked
    /// before dropping the queue.
    pub fn wait_for_waiters(&self) {
        let mut inner = self.inner.lock();
        while inner.waiter_count > 0 {
            self.not_empty.wait(&mut inner);
        }
    }
}

impl<T> Default for Queue<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Drop for Queue<T> {
    fn drop(&mut self) {
        // Ensure shutdown is set so any waiting threads can exit
        self.shutdown.store(true, Ordering::Release);
        self.not_empty.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn test_queue_new() {
        let queue: Queue<i32> = Queue::new();
        assert_eq!(queue.len(), 0);
        assert!(queue.is_empty());
    }

    #[test]
    fn test_queue_enqueue_dequeue() {
        let queue = Queue::new();

        let data1 = 42;
        let data2 = 100;
        let data3 = 200;

        queue.enqueue(data1);
        assert_eq!(queue.len(), 1);
        assert!(!queue.is_empty());

        queue.enqueue(data2);
        assert_eq!(queue.len(), 2);

        queue.enqueue(data3);
        assert_eq!(queue.len(), 3);

        let result1 = queue.dequeue();
        assert_eq!(result1, Some(42));
        assert_eq!(queue.len(), 2);

        let result2 = queue.dequeue();
        assert_eq!(result2, Some(100));
        assert_eq!(queue.len(), 1);

        let result3 = queue.dequeue();
        assert_eq!(result3, Some(200));
        assert_eq!(queue.len(), 0);
        assert!(queue.is_empty());

        let result4 = queue.dequeue();
        assert_eq!(result4, None);
    }

    #[test]
    fn test_queue_peek() {
        let queue = Queue::new();

        assert_eq!(queue.peek(), None);

        let data1 = 42;
        let data2 = 100;

        queue.enqueue(data1);
        let peek1 = queue.peek();
        assert_eq!(peek1, Some(42));
        assert_eq!(queue.len(), 1);

        queue.enqueue(data2);
        let peek2 = queue.peek();
        assert_eq!(peek2, Some(42));
        assert_eq!(queue.len(), 2);

        queue.dequeue();
        let peek3 = queue.peek();
        assert_eq!(peek3, Some(100));
    }

    #[test]
    fn test_queue_clear() {
        let queue = Queue::new();

        queue.enqueue(1);
        queue.enqueue(2);
        queue.enqueue(3);
        assert_eq!(queue.len(), 3);

        queue.clear();
        assert_eq!(queue.len(), 0);
        assert!(queue.is_empty());
    }

    #[test]
    fn test_queue_with_strings() {
        let queue = Queue::new();

        queue.enqueue(String::from("hello"));
        queue.enqueue(String::from("world"));
        queue.enqueue(String::from("test"));

        let result1 = queue.dequeue();
        assert_eq!(result1, Some(String::from("hello")));

        let result2 = queue.dequeue();
        assert_eq!(result2, Some(String::from("world")));

        let result3 = queue.dequeue();
        assert_eq!(result3, Some(String::from("test")));
    }

    #[test]
    fn test_queue_dequeue_wait() {
        let queue = Arc::new(Queue::new());
        let queue_clone = Arc::clone(&queue);

        let handle = thread::spawn(move || queue_clone.dequeue_wait());

        // Give the thread time to start waiting
        thread::sleep(Duration::from_millis(50));

        queue.enqueue(42);

        let result = handle.join().unwrap();
        assert_eq!(result, Some(42));
    }

    #[test]
    fn test_queue_threaded() {
        const NUM_PRODUCERS: usize = 3;
        const NUM_CONSUMERS: usize = 2;
        const ITEMS_PER_PRODUCER: usize = 50;

        let queue = Arc::new(Queue::new());
        let expected_total = NUM_PRODUCERS * ITEMS_PER_PRODUCER;

        let consumed_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        // Start consumers
        let mut consumer_handles = Vec::new();
        for _ in 0..NUM_CONSUMERS {
            let queue_clone = Arc::clone(&queue);
            let consumed_count_clone = Arc::clone(&consumed_count);

            let handle = thread::spawn(move || {
                loop {
                    if consumed_count_clone.load(Ordering::Relaxed) >= expected_total {
                        break;
                    }

                    if let Some(_data) = queue_clone.dequeue() {
                        consumed_count_clone.fetch_add(1, Ordering::Relaxed);
                    } else {
                        thread::yield_now();
                    }
                }
            });
            consumer_handles.push(handle);
        }

        // Start producers
        let mut producer_handles = Vec::new();
        for thread_id in 0..NUM_PRODUCERS {
            let queue_clone = Arc::clone(&queue);

            let handle = thread::spawn(move || {
                for i in 0..ITEMS_PER_PRODUCER {
                    let value = thread_id * 1000 + i;
                    queue_clone.enqueue(value);
                    thread::sleep(Duration::from_micros(100));
                }
            });
            producer_handles.push(handle);
        }

        // Wait for producers
        for handle in producer_handles {
            handle.join().unwrap();
        }

        // Wait for consumers
        for handle in consumer_handles {
            handle.join().unwrap();
        }

        assert_eq!(consumed_count.load(Ordering::Relaxed), expected_total);
        assert!(queue.is_empty());
    }

    #[test]
    fn test_queue_large_volume() {
        let queue = Queue::new();
        let num_items = 10000;

        for i in 0..num_items {
            queue.enqueue(i);
        }

        assert_eq!(queue.len(), num_items);

        for i in 0..num_items {
            let data = queue.dequeue();
            assert_eq!(data, Some(i));
        }

        assert!(queue.is_empty());
    }

    #[test]
    fn test_queue_foreach() {
        let queue = Queue::new();

        // Test empty queue
        let mut sum = 0;
        let mut count = 0;
        let result = queue.foreach(|&item| {
            sum += item;
            count += 1;
        });
        assert_eq!(result, 0);
        assert_eq!(count, 0);
        assert_eq!(sum, 0);

        // Add items
        queue.enqueue(10);
        queue.enqueue(20);
        queue.enqueue(30);
        queue.enqueue(40);

        // Iterate and sum
        sum = 0;
        count = 0;
        let result = queue.foreach(|&item| {
            sum += item;
            count += 1;
        });
        assert_eq!(result, 4);
        assert_eq!(count, 4);
        assert_eq!(sum, 100);

        // Verify items still in queue
        assert_eq!(queue.len(), 4);
    }

    #[test]
    fn test_queue_peek_at() {
        let queue = Queue::new();

        assert_eq!(queue.peek_at(0), None);
        assert_eq!(queue.peek_at(10), None);

        queue.enqueue(10);
        queue.enqueue(20);
        queue.enqueue(30);
        queue.enqueue(40);

        // Peek at each index
        assert_eq!(queue.peek_at(0), Some(10)); // oldest
        assert_eq!(queue.peek_at(1), Some(20));
        assert_eq!(queue.peek_at(2), Some(30));
        assert_eq!(queue.peek_at(3), Some(40)); // newest

        // Test out of bounds
        assert_eq!(queue.peek_at(4), None);
        assert_eq!(queue.peek_at(100), None);

        // Verify queue unchanged
        assert_eq!(queue.len(), 4);
    }

    #[test]
    fn test_queue_shutdown_with_waiting_threads() {
        let queue: Arc<Queue<i32>> = Arc::new(Queue::new());
        let queue_clone = Arc::clone(&queue);

        let started = Arc::new(AtomicBool::new(false));
        let started_clone = Arc::clone(&started);

        let handle = thread::spawn(move || {
            started_clone.store(true, Ordering::Release);
            queue_clone.dequeue_wait()
        });

        // Wait for thread to start
        while !started.load(Ordering::Acquire) {
            thread::yield_now();
        }
        thread::sleep(Duration::from_millis(10));

        // Shutdown the queue
        queue.shutdown();

        // Thread should return None
        let result = handle.join().unwrap();
        assert_eq!(result, None);
    }

    #[test]
    fn test_queue_multiple_waiters() {
        let queue = Arc::new(Queue::new());

        let mut waiter_handles = Vec::new();
        let values = vec![10, 20, 30, 40, 50];

        for _ in 0..5 {
            let queue_clone = Arc::clone(&queue);
            let handle = thread::spawn(move || queue_clone.dequeue_wait());
            waiter_handles.push(handle);
        }

        // Let threads start waiting
        thread::sleep(Duration::from_millis(50));

        // Enqueue 5 items, each waiter should get one
        for &value in &values {
            queue.enqueue(value);
            thread::sleep(Duration::from_millis(10));
        }

        let mut results: Vec<i32> = Vec::new();
        for handle in waiter_handles {
            if let Some(value) = handle.join().unwrap() {
                results.push(value);
            }
        }

        assert_eq!(results.len(), 5);
        results.sort();
        assert_eq!(results, values);

        assert!(queue.is_empty());
    }

    #[test]
    fn test_queue_is_empty() {
        let queue = Queue::new();

        assert!(queue.is_empty());

        queue.enqueue(1);
        assert!(!queue.is_empty());

        queue.dequeue();
        assert!(queue.is_empty());
    }

    #[test]
    fn test_queue_peek_at_boundary() {
        let queue = Queue::new();

        for i in 0..10 {
            queue.enqueue(i * 10);
        }

        // Test boundaries
        assert_eq!(queue.peek_at(0), Some(0));   // first
        assert_eq!(queue.peek_at(9), Some(90));  // last
        assert_eq!(queue.peek_at(10), None);     // out of bounds
        assert_eq!(queue.peek_at(100), None);    // way out of bounds
    }

    #[test]
    fn test_queue_foreach_empty() {
        let queue: Queue<i32> = Queue::new();

        let mut sum = 0;
        let mut count = 0;
        let result = queue.foreach(|&item| {
            sum += item;
            count += 1;
        });
        assert_eq!(result, 0);
        assert_eq!(count, 0);
        assert_eq!(sum, 0);
    }

    #[test]
    fn test_queue_drain() {
        let queue = Queue::new();
        queue.enqueue(1);
        queue.enqueue(2);
        queue.enqueue(3);

        let items = queue.drain();
        assert_eq!(items, vec![1, 2, 3]);
        assert!(queue.is_empty());
    }

    #[test]
    fn test_queue_foreach_mut() {
        let queue = Queue::new();
        queue.enqueue(1);
        queue.enqueue(2);
        queue.enqueue(3);

        queue.foreach_mut(|item| *item *= 2);

        assert_eq!(queue.dequeue(), Some(2));
        assert_eq!(queue.dequeue(), Some(4));
        assert_eq!(queue.dequeue(), Some(6));
    }

    #[test]
    fn test_queue_with_capacity() {
        let queue: Queue<i32> = Queue::with_capacity(100);
        assert!(queue.is_empty());

        for i in 0..100 {
            queue.enqueue(i);
        }
        assert_eq!(queue.len(), 100);
    }

    #[test]
    fn test_queue_default() {
        let queue: Queue<i32> = Queue::default();
        assert!(queue.is_empty());
    }
}
