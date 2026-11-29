use borsh::{BorshDeserialize, BorshSerialize};
use futures::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use libp2p::{StreamProtocol, request_response};

use std::{io::{self, Error, ErrorKind}, vec};

use crate::message::{NetworkRequest, NetworkResponse};

// Maximum size of one request or response: 1 GB.
const MAX_FRAME_SIZE: u32 = 1024 * 1024 * 1024;

#[derive(Clone, Default)]
pub struct BorshCodec;

impl BorshCodec {
    // Read a fixed length bytes
    async fn read<T, M>(io: &mut T) -> std::io::Result<M> 
    where
        T: AsyncRead + Unpin + Send,
        M: BorshDeserialize,
    {
        // Get first 4 bytes which is message length
        let mut len_bytes = [0u8; 4];

        io.read_exact(&mut len_bytes).await?;

        let len = u32::from_be_bytes(len_bytes);

        // Prevent excessively large allocations.
        if len > MAX_FRAME_SIZE {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "Message exceeds maximum allowed size",
            ));
        }

        // Read the seriallized message
        let mut msg_buf = vec![0u8; len as usize];

        io.read_exact(&mut msg_buf).await?;

        // Deserialize Borsh message.
        M::try_from_slice(&msg_buf).map_err(|e| {
            Error::new(ErrorKind::InvalidData, e)
        })
    }

    async fn write<T, M>(io: &mut T, msg: M) -> io::Result<()>
    where
        T: AsyncWrite + Unpin + Send,
        M: BorshSerialize,
    {
        let msg_buf = borsh::to_vec(&msg).map_err(|e| {
            Error::new(ErrorKind::InvalidData, e)
        })?;

        let len = u32::try_from(msg_buf.len()).map_err(|_| {
            Error::new(
                ErrorKind::InvalidData,
                "Message is too large",
            )
        })?;

        if len > MAX_FRAME_SIZE {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "Message exceeds maximum allowed size",
            ));
        }

        // Write length to io first
        io.write(&len.to_be_bytes()).await?;

        // Write serialized data
        io.write(&msg_buf).await?;

        // Signal that the message has been completely written.
        io.close().await?;

        Ok(())
    }
}

impl request_response::Codec for BorshCodec {
    type Protocol = StreamProtocol;
    type Request = NetworkRequest;
    type Response = NetworkResponse;

    fn read_request<T>(
        &mut self,
        _protocol: &Self::Protocol,
        io: &mut T,
    ) -> impl Future<Output = std::io::Result<Self::Request>> + Send
    where
        T: futures::prelude::AsyncRead + Unpin + Send
    {
        Box::pin(async move {
            Self::read(io).await
        })
    }

    fn read_response<T>(
        &mut self,
        _protocol: &Self::Protocol,
        io: &mut T,
    ) -> impl Future<Output = io::Result<Self::Response>> + Send
    where
        T: AsyncRead + Unpin + Send
    {
        Box::pin(async move {
            Self::read(io).await
        })   
    }

    fn write_request<T>(
        &mut self,
        _protocol: &Self::Protocol,
        io: &mut T,
        req: Self::Request,
    ) -> impl Future<Output = io::Result<()>> + Send
    where
        T: AsyncWrite + Unpin + Send
    {
        Box::pin(async move {
            Self::write(io, req).await
        })
    }

    fn write_response<T>(
        &mut self,
        _protocol: &Self::Protocol,
        io: &mut T,
        res: Self::Response,
    ) -> impl Future<Output = io::Result<()>> + Send
    where
        T: AsyncWrite + Unpin + Send
    {
        Box::pin(async move {
            Self::write(io, res).await
        })
    }
}